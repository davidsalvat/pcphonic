//! A PC [`Server`] and phone endpoints in one process over 127.0.0.1 (spec §10.2).

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use common::*;
use pcphonic_proto::datagram::{
    Datagram, MIC_EVENT_LEN, MicEvent, POSE_SAMPLE_LEN, PoseSample, decode, encode_mic,
    encode_pose, event_kind, pose_flags,
};
use pcphonic_proto::{
    ByeReason, CODEC_PCM_I16LE, ControlMsg, Hello, Majors, MicHeader, ModState, ModuleId,
    ModuleOpen, PROTO_MINOR,
};
use pcphonic_transport::{
    ConnectError, ControlStream, Identity, PairOutcome, PcTarget, PhoneEndpoint, PhoneEvent,
    PhoneSession, SERVER_NAME, Server, ServerEvent, TrustList, TrustState, WindowClosed,
    WindowTiming, client_config,
};
use tokio::sync::mpsc::UnboundedReceiver;

const SHORT: Duration = Duration::from_secs(3);

struct Pc {
    id: Identity,
    trust: Arc<TrustState>,
    server: Server,
    events: UnboundedReceiver<ServerEvent>,
    sink: TestSink,
}

impl Pc {
    fn target(&self) -> PcTarget {
        PcTarget {
            fp: self.id.fingerprint(),
            majors: None,
        }
    }

    fn addr(&self) -> std::net::SocketAddr {
        addr(self.server.local_port())
    }
}

fn start_pc(list: TrustList, tweak: impl FnOnce(&mut pcphonic_transport::ServerOptions)) -> Pc {
    let id = Identity::generate().unwrap();
    let trust = Arc::new(TrustState::new(list));
    let mut opts = server_options(&id, Arc::clone(&trust));
    tweak(&mut opts);
    let sink = TestSink::default();
    let (server, events) = Server::start(opts, Box::new(sink.clone())).unwrap();
    server.set_addresses(vec![lan()]);
    Pc {
        id,
        trust,
        server,
        events,
        sink,
    }
}

fn phone_endpoint(phone: &Identity) -> PhoneEndpoint {
    PhoneEndpoint::bind(client_options(phone)).unwrap()
}

/// A trusted phone connected to `pc`.
async fn connect(pc: &Pc, phone: &Identity) -> (PhoneEndpoint, PhoneSession) {
    let ep = phone_endpoint(phone);
    let s = ep.connect_addr(&pc.target(), pc.addr()).await.unwrap();
    (ep, s)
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
    let pcm: Vec<i16> = (0..480).map(|i| (i as i16).wrapping_mul(7)).collect();
    let h = MicHeader {
        seq,
        capture_time_us: u64::from(seq) * 10_000,
        send_time_us: u64::from(seq) * 10_000 + 5,
        codec: CODEC_PCM_I16LE,
        samples: 480,
    };
    let mut out = vec![0u8; 1200];
    let n = encode_mic(&h, &pcm, &mut out).unwrap();
    out.truncate(n);
    Bytes::from(out)
}

/// The next phone event within `within` (`None` on timeout).
async fn phone_event(s: &mut PhoneSession, within: Duration) -> Option<PhoneEvent> {
    tokio::time::timeout(within, s.next_event()).await.ok()
}

/// Seqs of the Mic frames the sink received.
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

// ---------------------------------------------------------------------------------------------
// Pairing
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn pair_ok_stores_phone_and_returns_pc_name_and_addresses() {
    let mut pc = start_pc(TrustList::default(), |_| {});
    let phone = Identity::generate().unwrap();
    let info = pc.server.open_pairing(vec![lan()]);
    assert_eq!(info.port, pc.server.local_port());
    assert_eq!(info.cert_fingerprint, pc.id.fingerprint());
    assert_eq!(info.addrs, vec![lan()]);
    assert!(matches!(
        next_event(&mut pc.events, SHORT).await,
        Some(ServerEvent::PairingCode(i)) if i == info
    ));

    let ep = phone_endpoint(&phone);
    let out = ep.pair_addr(&info, pc.addr()).await;
    assert_eq!(
        out,
        PairOutcome::Paired {
            pc_name: PC_NAME.into(),
            port: pc.server.local_port(),
            addrs: vec![lan()],
        }
    );
    assert!(pc.trust.is_trusted(&phone.fingerprint()));
    let mut paired = None;
    let mut closed = None;
    for _ in 0..2 {
        match next_event(&mut pc.events, SHORT).await {
            Some(ServerEvent::Paired(p)) => paired = Some(p),
            Some(ServerEvent::PairingClosed(w)) => closed = Some(w),
            _ => {}
        }
    }
    let paired = paired.expect("Paired event");
    assert_eq!(paired.fp, phone.fingerprint());
    assert_eq!(paired.name, "Pixel Test");
    assert_eq!(closed, Some(WindowClosed::Paired));
    assert!(!pc.trust.window_open());

    // The paired phone now connects normally.
    let mut s = ep.connect_addr(&pc.target(), pc.addr()).await.unwrap();
    assert!(matches!(
        phone_event(&mut s, SHORT).await,
        Some(PhoneEvent::Addresses { addrs, .. }) if addrs == vec![lan()]
    ));
}

#[tokio::test]
async fn wrong_token_is_used() {
    let pc = start_pc(TrustList::default(), |_| {});
    let phone = Identity::generate().unwrap();
    let mut info = pc.server.open_pairing(vec![lan()]);
    info.token[0] ^= 0xff;
    let out = phone_endpoint(&phone).pair_addr(&info, pc.addr()).await;
    assert_eq!(out, PairOutcome::Used);
    assert!(!pc.trust.is_trusted(&phone.fingerprint()));
}

#[tokio::test]
async fn expired_token_is_expired() {
    let mut pc = start_pc(TrustList::default(), |o| {
        o.window_timing = WindowTiming {
            lifetime: Duration::from_millis(300),
            grace: Duration::from_millis(100),
        };
    });
    let phone = Identity::generate().unwrap();
    let info = pc.server.open_pairing(vec![lan()]);
    // The first code, then one per rotation.
    let mut codes = 0;
    let end = Instant::now() + SHORT;
    while codes < 3 && Instant::now() < end {
        if let Some(ServerEvent::PairingCode(_)) = next_event(&mut pc.events, SHORT).await {
            codes += 1;
        }
    }
    assert_eq!(codes, 3, "two rotations expected");
    let out = phone_endpoint(&phone).pair_addr(&info, pc.addr()).await;
    assert_eq!(out, PairOutcome::Expired);
}

#[tokio::test]
async fn consumed_token_reuse_is_used() {
    let pc = start_pc(TrustList::default(), |_| {});
    let phone = Identity::generate().unwrap();
    let info = pc.server.open_pairing(vec![lan()]);
    let ep = phone_endpoint(&phone);
    assert!(matches!(
        ep.pair_addr(&info, pc.addr()).await,
        PairOutcome::Paired { .. }
    ));
    // The same phone (now trusted) gets past TLS; the window says it is closed.
    assert_eq!(ep.pair_addr(&info, pc.addr()).await, PairOutcome::Used);
    // Another phone is refused at TLS (no window), after it verified the genuine PC.
    let other = Identity::generate().unwrap();
    let out = phone_endpoint(&other).pair_addr(&info, pc.addr()).await;
    assert_eq!(out, PairOutcome::Used);
}

#[tokio::test]
async fn unauthenticated_peer_closed_after_5s_without_pair_request() {
    let pc = start_pc(TrustList::default(), |_| {});
    let phone = Identity::generate().unwrap();
    pc.server.open_pairing(vec![lan()]);
    // A raw client: Hello, then nothing.
    let (cfg, _) = client_config(
        &phone,
        pc.id.fingerprint(),
        pcphonic_transport::Congestion::Floor,
    )
    .unwrap();
    let ep =
        pcphonic_transport::make_endpoint(std::net::UdpSocket::bind("127.0.0.1:0").unwrap(), None)
            .unwrap();
    let conn = ep
        .connect_with(cfg, pc.addr(), SERVER_NAME)
        .unwrap()
        .await
        .unwrap();
    let t0 = Instant::now();
    let (send, recv) = conn.open_bi().await.unwrap();
    let mut ctl = ControlStream::new(send, recv);
    ctl.send(&ControlMsg::Hello(Hello {
        minor: 0,
        app_version: "0.2.0".into(),
        name: "x".into(),
        modules: 0b11,
    }))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(8), conn.closed())
        .await
        .expect("still open after 8 s");
    let took = t0.elapsed();
    assert!(
        took >= Duration::from_millis(4_500) && took <= Duration::from_millis(6_500),
        "closed after {took:?}"
    );
    assert!(!pc.trust.is_trusted(&phone.fingerprint()));
}

// ---------------------------------------------------------------------------------------------
// Trust and versions
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn unknown_phone_without_window_is_forgotten() {
    let pc = start_pc(TrustList::default(), |_| {});
    let phone = Identity::generate().unwrap();
    let r = phone_endpoint(&phone)
        .connect_addr(&pc.target(), pc.addr())
        .await;
    assert!(matches!(r, Err(ConnectError::Forgotten)), "{:?}", r.err());
}

/// The genuine PC says `Bye{Forgotten}` to our `Hello` (it forgot the phone between the TLS
/// handshake and the session): final at once (spec §3.5), unlike a TLS refusal, which needs
/// three in a row. A fake PC with the real PC's identity says it deterministically.
#[tokio::test]
async fn bye_forgotten_during_connect_is_final() {
    let phone = Identity::generate().unwrap();
    let pc_id = Identity::generate().unwrap();
    let trust = Arc::new(TrustState::new(trusted(&[&phone])));
    let cfg = pcphonic_transport::server_config(
        &pc_id,
        Arc::clone(&trust),
        pcphonic_transport::Congestion::Floor,
    )
    .unwrap();
    let ep = pcphonic_transport::make_endpoint(
        std::net::UdpSocket::bind("127.0.0.1:0").unwrap(),
        Some(cfg),
    )
    .unwrap();
    let port = ep.local_addr().unwrap().port();
    let server = ep.clone();
    let fake = tokio::spawn(async move {
        let conn = server.accept().await.unwrap().await.unwrap();
        let (send, recv) = conn.accept_bi().await.unwrap();
        let mut ctl = ControlStream::new(send, recv);
        assert!(matches!(ctl.recv().await, Ok(Some(ControlMsg::Hello(_)))));
        ctl.send(&ControlMsg::Bye(ByeReason::Forgotten))
            .await
            .unwrap();
        // Keep the connection until the phone has read the answer.
        conn.closed().await;
    });
    let target = PcTarget {
        fp: pc_id.fingerprint(),
        majors: None,
    };
    let r = phone_endpoint(&phone)
        .connect_addr(&target, addr(port))
        .await;
    assert!(
        matches!(r, Err(ConnectError::SaidForgotten)),
        "{:?}",
        r.err()
    );
    fake.await.unwrap();
}

#[tokio::test]
async fn impostor_pc_is_unreachable_not_forgotten() {
    let pc = start_pc(TrustList::default(), |_| {});
    let phone = Identity::generate().unwrap();
    let wrong = PcTarget {
        fp: Identity::generate().unwrap().fingerprint(),
        majors: None,
    };
    let r = phone_endpoint(&phone).connect_addr(&wrong, pc.addr()).await;
    assert!(matches!(r, Err(ConnectError::Unreachable)), "{:?}", r.err());
}

#[tokio::test]
async fn forgotten_while_connected_gets_bye_forgotten_within_1500ms() {
    let phone = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, mut s) = connect(&pc, &phone).await;
    assert!(matches!(
        next_event(&mut pc.events, SHORT).await,
        Some(ServerEvent::Connected { fp, name }) if fp == phone.fingerprint() && name == "Pixel Test"
    ));
    let t0 = Instant::now();
    pc.server.reload_trust(TrustList::default());
    loop {
        match phone_event(&mut s, Duration::from_millis(1_500)).await {
            Some(PhoneEvent::Bye(ByeReason::Forgotten)) => break,
            Some(PhoneEvent::Addresses { .. }) => continue,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(t0.elapsed() <= Duration::from_millis(1_500));
    assert!(matches!(
        phone_event(&mut s, SHORT).await,
        Some(PhoneEvent::Closed)
    ));
    assert!(matches!(
        next_event(&mut pc.events, SHORT).await,
        Some(ServerEvent::Disconnected { fp, .. }) if fp == phone.fingerprint()
    ));
}

async fn alpn_case(server_major: u8, known: bool) -> ConnectError {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |o| {
        o.majors = Majors::new(&[server_major]).unwrap();
    });
    let target = PcTarget {
        fp: pc.id.fingerprint(),
        majors: known.then(|| Majors::new(&[server_major]).unwrap()),
    };
    phone_endpoint(&phone)
        .connect_addr(&target, pc.addr())
        .await
        .err()
        .expect("an ALPN mismatch must fail")
}

#[tokio::test]
async fn alpn_mismatch_update_pc_when_pc_older() {
    assert_eq!(alpn_case(1, true).await, ConnectError::UpdatePc);
}

#[tokio::test]
async fn alpn_mismatch_update_phone_when_pc_newer() {
    assert_eq!(alpn_case(3, true).await, ConnectError::UpdatePhone);
}

#[tokio::test]
async fn alpn_mismatch_update_needed_when_majors_unknown() {
    assert_eq!(alpn_case(3, false).await, ConnectError::UpdateNeeded);
}

#[tokio::test]
async fn pair_alpn_mismatch_uses_qr_majors() {
    let pc = start_pc(TrustList::default(), |o| {
        o.majors = Majors::new(&[3]).unwrap();
    });
    let info = pc.server.open_pairing(vec![lan()]);
    assert_eq!(info.majors, Majors::new(&[3]));
    let phone = Identity::generate().unwrap();
    let out = phone_endpoint(&phone).pair_addr(&info, pc.addr()).await;
    assert_eq!(out, PairOutcome::UpdatePhone);
}

// ---------------------------------------------------------------------------------------------
// One connection per phone, Mic arbitration
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn second_connection_same_phone_replaces_first() {
    let phone = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep1, mut s1) = connect(&pc, &phone).await;
    let (_ep2, mut s2) = connect(&pc, &phone).await;
    loop {
        match phone_event(&mut s1, SHORT).await {
            Some(PhoneEvent::Bye(ByeReason::Replaced)) => break,
            Some(PhoneEvent::Addresses { .. }) => continue,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(matches!(
        phone_event(&mut s1, SHORT).await,
        Some(PhoneEvent::Closed)
    ));
    // The new connection works.
    s2.open_mic(mic_open()).await.unwrap();
    loop {
        match phone_event(&mut s2, SHORT).await {
            Some(PhoneEvent::MicState(ModState::Open)) => break,
            Some(PhoneEvent::Addresses { .. }) => continue,
            other => panic!("unexpected {other:?}"),
        }
    }
    // One Connected, no Disconnected for the replaced connection.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let events = drain(&mut pc.events);
    let connected = events
        .iter()
        .filter(|e| matches!(e, ServerEvent::Connected { .. }))
        .count();
    assert_eq!(connected, 1, "{events:?}");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, ServerEvent::Disconnected { .. })),
        "{events:?}"
    );
}

/// Waits for `MicState(want)`, skipping `Addresses`.
async fn expect_mic(s: &mut PhoneSession, want: ModState) {
    loop {
        match phone_event(s, SHORT).await {
            Some(PhoneEvent::MicState(st)) if st == want => return,
            Some(PhoneEvent::Addresses { .. }) => continue,
            other => panic!("expected MicState({want:?}), got {other:?}"),
        }
    }
}

/// No `MicState` (nor close) arrives within `within`.
async fn expect_no_mic_change(s: &mut PhoneSession, within: Duration) {
    let end = tokio::time::Instant::now() + within;
    loop {
        match tokio::time::timeout_at(end, s.next_event()).await {
            Err(_) => return,
            Ok(PhoneEvent::Addresses { .. }) => continue,
            Ok(other) => panic!("unexpected {other:?}"),
        }
    }
}

#[tokio::test]
async fn second_phone_busy_then_open_when_first_stops() {
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&a, &b]), |_| {});
    let (_ea, mut sa) = connect(&pc, &a).await;
    let (_eb, mut sb) = connect(&pc, &b).await;
    sa.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sa, ModState::Open).await;
    sb.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sb, ModState::Busy).await;
    assert_eq!(pc.sink.get(|r| r.started.len()), 1);

    sa.close_mic().await;
    // The waiting phone is told, on the same connection.
    expect_mic(&mut sb, ModState::Open).await;
    assert!(eventually(SHORT, || pc.sink.get(|r| r.ended == 1)).await);
    sb.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sb, ModState::Open).await;
    assert!(eventually(SHORT, || pc.sink.get(|r| r.started.len() == 2)).await);
    sb.send_mic(mic_frame(7)).unwrap();
    assert!(eventually(SHORT, || sink_seqs(&pc.sink) == vec![7]).await);

    let events = drain(&mut pc.events);
    let started: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            ServerEvent::MicStarted { fp } => Some(*fp),
            _ => None,
        })
        .collect();
    assert_eq!(started, vec![a.fingerprint(), b.fingerprint()]);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServerEvent::MicStopped { fp } if *fp == a.fingerprint()))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, ServerEvent::Disconnected { .. }))
    );
}

#[tokio::test]
async fn owner_leaving_frees_mic_for_waiting_phone() {
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&a, &b]), |_| {});
    let (_ea, mut sa) = connect(&pc, &a).await;
    let (_eb, mut sb) = connect(&pc, &b).await;
    sa.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sa, ModState::Open).await;
    sb.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sb, ModState::Busy).await;
    sa.close(ByeReason::UserStopped).await;
    expect_mic(&mut sb, ModState::Open).await;
    assert!(eventually(SHORT, || pc.sink.get(|r| r.ended == 1)).await);
}

#[tokio::test]
async fn replacement_keeps_mic_owner_without_stream_end() {
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&a, &b]), |_| {});
    let (_ea, mut sa) = connect(&pc, &a).await;
    let (_eb, mut sb) = connect(&pc, &b).await;
    sa.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sa, ModState::Open).await;
    sa.send_mic(mic_frame(1)).unwrap();
    assert!(eventually(SHORT, || sink_seqs(&pc.sink) == vec![1]).await);
    sb.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sb, ModState::Busy).await;

    // Phone A comes back on a new connection (wifi → cable) and carries on.
    let (_ea2, mut sa2) = connect(&pc, &a).await;
    loop {
        match phone_event(&mut sa, SHORT).await {
            Some(PhoneEvent::Bye(ByeReason::Replaced)) => break,
            Some(PhoneEvent::Addresses { .. }) => continue,
            other => panic!("unexpected {other:?}"),
        }
    }
    sa2.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sa2, ModState::Open).await;
    sa2.send_mic(mic_frame(2)).unwrap();
    assert!(eventually(SHORT, || sink_seqs(&pc.sink) == vec![1, 2]).await);
    // The old connection is gone for good, and its frames are not taken.
    assert!(matches!(
        phone_event(&mut sa, SHORT).await,
        Some(PhoneEvent::Closed)
    ));

    assert_eq!(pc.sink.get(|r| r.ended), 0, "stream_ended on a replacement");
    assert_eq!(pc.sink.get(|r| r.started.len()), 1);
    expect_no_mic_change(&mut sb, Duration::from_millis(300)).await;
    let events = drain(&mut pc.events);
    assert!(
        !events.iter().any(|e| matches!(
            e,
            ServerEvent::MicStopped { .. } | ServerEvent::Disconnected { .. }
        )),
        "{events:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Datagrams and clock sync
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn thousand_mic_datagrams_arrive_and_decode() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, mut s) = connect(&pc, &phone).await;
    assert!(s.max_datagram_size().unwrap() >= 985);
    s.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut s, ModState::Open).await;
    let conn = s.mic_sender();
    for seq in 0..1000 {
        conn.send_frame_wait(mic_frame(seq)).await.unwrap();
        if seq % 4 == 3 {
            tokio::task::yield_now().await;
        }
    }
    assert!(
        eventually(Duration::from_secs(5), || sink_seqs(&pc.sink).len() == 1000).await,
        "got {}",
        sink_seqs(&pc.sink).len()
    );
    let mut seqs = sink_seqs(&pc.sink);
    seqs.sort_unstable();
    assert_eq!(seqs, (0..1000).collect::<Vec<_>>());
    pc.sink.get(|r| {
        for (d, _) in &r.datagrams {
            if let Ok(Datagram::MicFrame { header, payload }) = decode(d) {
                assert_eq!(header.samples, 480);
                assert_eq!(payload.len(), 960);
                assert_eq!(header.send_time_us, header.capture_time_us + 5);
            }
        }
    });
}

#[tokio::test]
async fn clock_ping_pong_round_trip() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let mut opts = client_options(&phone);
    opts.clock = counting_clock(1_000_000_000);
    let ep = PhoneEndpoint::bind(opts).unwrap();
    let mut s = ep.connect_addr(&pc.target(), pc.addr()).await.unwrap();
    s.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut s, ModState::Open).await;
    let pong = |sink: &TestSink| {
        sink.get(|r| {
            r.datagrams.iter().find_map(|(d, arrival)| match decode(d) {
                Ok(Datagram::ClockPong { id, t0, t1, t2 }) => Some((id, t0, t1, t2, *arrival)),
                _ => None,
            })
        })
    };
    assert!(eventually(SHORT, || pong(&pc.sink).is_some()).await);
    let (id, t0, t1, t2, arrival) = pong(&pc.sink).unwrap();
    assert!(pc.sink.get(|r| r.pings.contains(&id)));
    // t1/t2 come from the phone's clock, t0 and the arrival stamp from the PC's.
    assert!(t1 >= 1_000_000_000 && t2 > t1, "t1 {t1} t2 {t2}");
    assert!(arrival >= t0, "arrival {arrival} t0 {t0}");
    assert!(s.last_heard_us() >= 1_000_000_000);
    // Fast rate for the first 5 s: several pings within half a second.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(pc.sink.get(|r| r.pings.len()) >= 3);
    // Only pongs to the sink's own pings reach it (the PC's liveness pings sent before the
    // stream started are answered too, and must be filtered out).
    pc.sink.get(|r| {
        for (d, _) in &r.datagrams {
            if let Ok(Datagram::ClockPong { id, .. }) = decode(d) {
                assert!(r.pings.contains(&id), "foreign pong {id}");
            }
        }
    });
}

#[tokio::test]
async fn datagrams_before_ready_are_dropped() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (cfg, _) = client_config(
        &phone,
        pc.id.fingerprint(),
        pcphonic_transport::Congestion::Floor,
    )
    .unwrap();
    let ep =
        pcphonic_transport::make_endpoint(std::net::UdpSocket::bind("127.0.0.1:0").unwrap(), None)
            .unwrap();
    let conn = ep
        .connect_with(cfg, pc.addr(), SERVER_NAME)
        .unwrap()
        .await
        .unwrap();
    // Before Hello: Mic frames and a datagram of an unknown module.
    for seq in 9_000..9_005u32 {
        conn.send_datagram_wait(mic_frame(seq)).await.unwrap();
    }
    conn.send_datagram_wait(Bytes::from_static(&[4, 0, 1, 2, 3]))
        .await
        .unwrap();
    assert!(eventually(SHORT, || pc.server.dropped_datagrams() >= 6).await);

    let (send, recv) = conn.open_bi().await.unwrap();
    let mut ctl = ControlStream::new(send, recv);
    ctl.send(&ControlMsg::Hello(Hello {
        minor: 0,
        app_version: "0.2.0".into(),
        name: "x".into(),
        modules: 0b11,
    }))
    .await
    .unwrap();
    assert!(matches!(
        ctl.recv().await.unwrap(),
        Some(ControlMsg::Hello(_))
    ));
    // Ready, but the Mic is not open yet: still dropped.
    conn.send_datagram(mic_frame(9_100)).unwrap();
    assert!(eventually(SHORT, || pc.server.dropped_datagrams() >= 7).await);
    ctl.send(&ControlMsg::ModuleOpen(mic_open())).await.unwrap();
    loop {
        match ctl.recv().await.unwrap() {
            Some(ControlMsg::ModuleState { state, .. }) => {
                assert_eq!(state, ModState::Open);
                break;
            }
            Some(_) => continue,
            None => panic!("stream ended"),
        }
    }
    for seq in 0..3 {
        conn.send_datagram(mic_frame(seq)).unwrap();
    }
    assert!(eventually(SHORT, || sink_seqs(&pc.sink).len() == 3).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut seqs = sink_seqs(&pc.sink);
    seqs.sort_unstable();
    assert_eq!(seqs, vec![0, 1, 2]);
}

#[tokio::test]
async fn shutdown_sends_bye_pc_stopping() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, mut s) = connect(&pc, &phone).await;
    s.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut s, ModState::Open).await;
    let sink = pc.sink.clone();
    let t0 = Instant::now();
    pc.server.shutdown().await;
    assert!(t0.elapsed() < Duration::from_secs(3));
    loop {
        match phone_event(&mut s, SHORT).await {
            Some(PhoneEvent::Bye(ByeReason::PcStopping)) => break,
            Some(PhoneEvent::Addresses { .. }) => continue,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(matches!(
        phone_event(&mut s, SHORT).await,
        Some(PhoneEvent::Closed)
    ));
    assert_eq!(sink.get(|r| r.ended), 1);
}

#[tokio::test]
async fn busy_port_falls_back_to_another() {
    let taken = pcphonic_transport::bind_udp(0).unwrap();
    let port = taken.local_addr().unwrap().port();
    let pc = start_pc(TrustList::default(), |o| o.port = port);
    assert_ne!(pc.server.local_port(), port);
    assert_ne!(pc.server.local_port(), 0);
}

#[tokio::test]
async fn rebind_keeps_the_session_streaming() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (ep, mut s) = connect(&pc, &phone).await;
    s.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut s, ModState::Open).await;
    s.send_mic(mic_frame(1)).unwrap();
    assert!(eventually(SHORT, || sink_seqs(&pc.sink) == vec![1]).await);
    // A network change: new local socket, same connection.
    ep.rebind().unwrap();
    s.send_mic(mic_frame(2)).unwrap();
    assert!(eventually(SHORT, || sink_seqs(&pc.sink).contains(&2)).await);
}

// ---------------------------------------------------------------------------------------------
// Review fixes: revocation race, liveness of idle phones, Mic reservation deadline
// ---------------------------------------------------------------------------------------------

/// A raw phone connection whose TLS is done but which has not said `Hello` yet.
async fn raw_connection(pc: &Pc, phone: &Identity) -> (quinn::Endpoint, quinn::Connection) {
    let (cfg, _) = client_config(
        phone,
        pc.id.fingerprint(),
        pcphonic_transport::Congestion::Floor,
    )
    .unwrap();
    let ep =
        pcphonic_transport::make_endpoint(std::net::UdpSocket::bind("127.0.0.1:0").unwrap(), None)
            .unwrap();
    let conn = ep
        .connect_with(cfg, pc.addr(), SERVER_NAME)
        .unwrap()
        .await
        .unwrap();
    (ep, conn)
}

#[tokio::test]
async fn forgotten_between_tls_and_hello_gets_bye_forgotten() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, conn) = raw_connection(&pc, &phone).await;
    // Let the PC finish its side of TLS (it judges the phone's certificate after the phone is
    // done), then forget the phone before its session is registered.
    tokio::time::sleep(Duration::from_millis(300)).await;
    pc.server.reload_trust(TrustList::default());
    let (send, recv) = conn.open_bi().await.unwrap();
    let mut ctl = ControlStream::new(send, recv);
    ctl.send(&ControlMsg::Hello(Hello {
        minor: 0,
        app_version: "0.2.0".into(),
        name: "x".into(),
        modules: 0b11,
    }))
    .await
    .unwrap();
    let got = tokio::time::timeout(Duration::from_millis(1_500), ctl.recv())
        .await
        .expect("no answer within 1.5 s")
        .unwrap();
    assert_eq!(got, Some(ControlMsg::Bye(ByeReason::Forgotten)));
}

#[tokio::test]
async fn busy_phone_keeps_hearing_the_pc() {
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&a, &b]), |_| {});
    let (_ea, mut sa) = connect(&pc, &a).await;
    let (_eb, mut sb) = connect(&pc, &b).await;
    sa.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sa, ModState::Open).await;
    sb.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sb, ModState::Busy).await;
    // Over 3 s the waiting phone never goes 1.5 s without hearing the PC.
    let mut last = sb.last_heard_us();
    let mut last_change = Instant::now();
    let end = Instant::now() + Duration::from_secs(3);
    let mut changes = 0;
    while Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let now = sb.last_heard_us();
        if now != last {
            last = now;
            last_change = Instant::now();
            changes += 1;
        }
        assert!(
            last_change.elapsed() < Duration::from_millis(1_500),
            "silent for {:?}",
            last_change.elapsed()
        );
    }
    assert!(changes >= 2, "{changes} changes");
    // Their pongs never reach the sink (only the streaming phone's do).
    assert_eq!(pc.sink.get(|r| r.started.len()), 1);
}

fn short_reserve(o: &mut pcphonic_transport::ServerOptions) {
    o.mic_reserve_timeout = Duration::from_millis(300);
}

#[tokio::test]
async fn reserved_mic_passes_on_when_the_waiter_does_not_open() {
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let c = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&a, &b, &c]), short_reserve);
    let (_ea, mut sa) = connect(&pc, &a).await;
    let (_eb, mut sb) = connect(&pc, &b).await;
    let (_ec, mut sc) = connect(&pc, &c).await;
    sa.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sa, ModState::Open).await;
    sb.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sb, ModState::Busy).await;
    sc.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sc, ModState::Busy).await;

    sa.close_mic().await;
    expect_mic(&mut sb, ModState::Open).await;
    // B never opens: after the deadline it is Busy again and C is offered the Mic.
    expect_mic(&mut sb, ModState::Busy).await;
    expect_mic(&mut sc, ModState::Open).await;
    sc.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sc, ModState::Open).await;
    assert!(eventually(SHORT, || pc.sink.get(|r| r.started.len() == 2)).await);
    // C owns it now: B stays waiting.
    expect_no_mic_change(&mut sb, Duration::from_millis(500)).await;
}

#[tokio::test]
async fn reserved_mic_becomes_free_with_no_other_waiter() {
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&a, &b]), short_reserve);
    let (_ea, mut sa) = connect(&pc, &a).await;
    let (_eb, mut sb) = connect(&pc, &b).await;
    sa.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sa, ModState::Open).await;
    sb.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sb, ModState::Busy).await;
    sa.close_mic().await;
    expect_mic(&mut sb, ModState::Open).await;
    // B misses its reservation and nobody else waits: the Mic is free and B is told so again
    // (`Open`, not `Busy`), once: no further offers follow.
    expect_mic(&mut sb, ModState::Open).await;
    expect_no_mic_change(&mut sb, Duration::from_millis(600)).await;
    // Free: whoever asks first gets it.
    sa.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sa, ModState::Open).await;
    // A late open from B competes normally.
    sb.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sb, ModState::Busy).await;
}

#[tokio::test]
async fn reservation_kept_when_the_waiter_opens_in_time() {
    let a = Identity::generate().unwrap();
    let b = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&a, &b]), short_reserve);
    let (_ea, mut sa) = connect(&pc, &a).await;
    let (_eb, mut sb) = connect(&pc, &b).await;
    sa.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sa, ModState::Open).await;
    sb.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sb, ModState::Busy).await;
    sa.close_mic().await;
    expect_mic(&mut sb, ModState::Open).await;
    sb.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut sb, ModState::Open).await;
    // Past the deadline nothing changes.
    expect_no_mic_change(&mut sb, Duration::from_millis(600)).await;
    sb.send_mic(mic_frame(3)).unwrap();
    assert!(eventually(SHORT, || sink_seqs(&pc.sink).contains(&3)).await);
}

#[tokio::test]
async fn pongs_to_idle_pings_are_not_counted_as_dropped() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, s) = connect(&pc, &phone).await;
    let first = s.last_heard_us();
    // Connected but not streaming: the PC pings at 1/s and the phone answers every ping.
    assert!(eventually(Duration::from_secs(4), || s.last_heard_us() != first).await);
    tokio::time::sleep(Duration::from_millis(2_200)).await;
    assert_eq!(pc.server.dropped_datagrams(), 0);
}

// ---------------------------------------------------------------------------------------------
// Discovery and candidate racing (task 4)
// ---------------------------------------------------------------------------------------------

/// A UDP socket that swallows everything: a candidate address where nothing answers.
fn black_hole() -> (std::net::UdpSocket, std::net::SocketAddr) {
    let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let a = s.local_addr().unwrap();
    (s, a)
}

#[tokio::test]
async fn responder_answers_own_id_only() {
    use pcphonic_proto::PcId;
    use pcphonic_transport::{Prober, run_responder};
    use std::sync::atomic::AtomicU16;

    let own = PcId([1, 2, 3, 4, 5, 6, 7, 8]);
    let majors = Majors::new(&[2, 3]).unwrap();
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = [socket.local_addr().unwrap()];
    let port = Arc::new(AtomicU16::new(47_801));
    let responder = tokio::spawn(run_responder(socket, own, Arc::clone(&port), majors));
    let prober = Prober::bind().unwrap();

    // Another PC's id: silence.
    assert_eq!(prober.send(&target, PcId([9; 8]), 1).await, 1);
    assert_eq!(prober.recv_reply(1, Duration::from_millis(300)).await, None);
    // Garbage: silence, and the responder keeps going.
    let raw = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    raw.send_to(b"PC\x02\x06short", target[0]).unwrap();
    raw.send_to(b"hello", target[0]).unwrap();
    raw.send_to(&[0x50; 1_400], target[0]).unwrap();
    // Ours: the QUIC port at the source IP, and our majors.
    prober.send(&target, own, 2).await;
    assert_eq!(
        prober.recv_reply(2, Duration::from_millis(500)).await,
        Some((addr(47_801), majors))
    );
    // A reply to another nonce is not ours.
    prober.send(&target, own, 3).await;
    assert_eq!(prober.recv_reply(4, Duration::from_millis(300)).await, None);
    // The port is read per reply.
    port.store(50_000, std::sync::atomic::Ordering::Relaxed);
    prober.send(&target, own, 5).await;
    assert_eq!(
        prober.recv_reply(5, Duration::from_millis(500)).await,
        Some((addr(50_000), majors))
    );
    responder.abort();
}

#[tokio::test]
async fn race_prefers_working_address() {
    use pcphonic_transport::{CandidateSet, Source};

    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_hole, hole) = black_hole();
    let mut c = CandidateSet::new();
    c.add(pc.addr(), Source::Probe);
    c.add(hole, Source::Cable);
    let ep = phone_endpoint(&phone);
    let t0 = Instant::now();
    let mut s = ep.connect(&pc.target(), &c).await.unwrap();
    // Not after the black hole's 2 s handshake timeout: one stagger later.
    assert!(
        t0.elapsed() < Duration::from_millis(1_500),
        "{:?}",
        t0.elapsed()
    );
    s.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut s, ModState::Open).await;
}

#[tokio::test]
async fn stale_address_now_another_pc_is_not_forgotten() {
    use pcphonic_transport::{CandidateSet, Source};

    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    // Another PC (which even trusts this phone) now has one of the stored addresses.
    let other = start_pc(trusted(&[&phone]), |_| {});
    let ep = phone_endpoint(&phone);

    let mut both = CandidateSet::new();
    both.add(other.addr(), Source::Cable);
    both.add(pc.addr(), Source::LastKnown);
    assert!(ep.connect(&pc.target(), &both).await.is_ok());

    let mut stale = CandidateSet::new();
    stale.add(other.addr(), Source::LastKnown);
    assert_eq!(
        ep.connect(&pc.target(), &stale).await.err(),
        Some(ConnectError::Unreachable)
    );
    // No candidates at all: unreachable at once.
    assert_eq!(
        ep.connect(&pc.target(), &CandidateSet::new()).await.err(),
        Some(ConnectError::Unreachable)
    );
}

#[tokio::test]
async fn connect_race_reports_forgotten_over_unreachable() {
    use pcphonic_transport::{CandidateSet, Source};

    let phone = Identity::generate().unwrap();
    let pc = start_pc(TrustList::default(), |_| {});
    let (_hole, hole) = black_hole();
    let mut c = CandidateSet::new();
    c.add(hole, Source::Cable);
    c.add(pc.addr(), Source::LastKnown);
    let ep = phone_endpoint(&phone);
    assert_eq!(
        ep.connect(&pc.target(), &c).await.err(),
        Some(ConnectError::Forgotten)
    );
}

#[tokio::test]
async fn pair_races_the_qr_addresses() {
    let pc = start_pc(TrustList::default(), |_| {});
    let phone = Identity::generate().unwrap();
    let mut info = pc.server.open_pairing(vec![lan()]);
    // The first QR address leads nowhere (documentation range), the second is the PC.
    info.addrs = vec![
        "192.0.2.1".parse().unwrap(),
        std::net::IpAddr::from([127, 0, 0, 1]),
    ];
    let ep = phone_endpoint(&phone);
    let t0 = Instant::now();
    let out = ep.pair(&info).await;
    assert!(matches!(out, PairOutcome::Paired { .. }), "{out:?}");
    assert!(
        t0.elapsed() < Duration::from_millis(1_500),
        "{:?}",
        t0.elapsed()
    );
    assert!(pc.trust.is_trusted(&phone.fingerprint()));
    // The token travelled once: the window is closed, and pairing again says so.
    assert_eq!(ep.pair(&info).await, PairOutcome::Used);
}

fn listed_phone(n: u8) -> pcphonic_transport::TrustedPhone {
    pcphonic_transport::TrustedPhone {
        fp: [n; 32],
        name: format!("P{n}"),
        paired_at: 1,
        last_seen: 1,
    }
}

/// A phone paired while the desktop reloads its trust file must survive the reload: the new
/// list is computed from the live one under the trust lock (no copy-then-replace window).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reload_trust_with_keeps_phones_paired_concurrently() {
    let pc = start_pc(TrustList::default(), |_| {});
    let trust = Arc::clone(&pc.trust);
    // Pairings land the way `check_token` adds them: straight into the live list.
    let pairer = std::thread::spawn(move || {
        for n in 1..=30u8 {
            trust.with_list(|l| l.add(listed_phone(n)));
            std::thread::sleep(Duration::from_micros(200));
        }
    });
    // Meanwhile the desktop reloads over and over; its merge keeps every in-memory phone.
    while !pairer.is_finished() {
        pc.server.reload_trust_with(|memory| {
            // A slow merge widens any race window.
            std::thread::sleep(Duration::from_micros(300));
            memory.clone()
        });
    }
    pairer.join().unwrap();
    let n = pc.trust.with_list(|l| l.phones().len());
    assert_eq!(n, 30, "a phone paired during a reload was dropped");
}

#[tokio::test]
async fn reload_trust_with_evicts_a_phone_it_drops() {
    let phone = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, mut s) = connect(&pc, &phone).await;
    assert!(matches!(
        next_event(&mut pc.events, SHORT).await,
        Some(ServerEvent::Connected { .. })
    ));
    let fp = phone.fingerprint();
    pc.server.reload_trust_with(|memory| {
        let mut kept = TrustList::default();
        for p in memory.phones().iter().filter(|p| p.fp != fp) {
            kept.add(p.clone());
        }
        kept
    });
    loop {
        match phone_event(&mut s, Duration::from_millis(1_500)).await {
            Some(PhoneEvent::Bye(ByeReason::Forgotten)) => break,
            Some(PhoneEvent::Addresses { .. }) => continue,
            other => panic!("unexpected {other:?}"),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// MicEvent (minor 1) and version compatibility
// ---------------------------------------------------------------------------------------------

fn sensor_event(event_seq: u16) -> MicEvent {
    MicEvent {
        event_seq,
        capture_time_us: 42_000,
        kind: event_kind::PROXIMITY,
        value: 1,
    }
}

/// MicEvents the sink received.
fn sink_events(sink: &TestSink) -> Vec<MicEvent> {
    sink.get(|r| {
        r.datagrams
            .iter()
            .filter_map(|(d, _)| match decode(d) {
                Ok(Datagram::MicEvent(e)) => Some(e),
                _ => None,
            })
            .collect()
    })
}

#[tokio::test]
async fn pc_minor_is_reported() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, s) = connect(&pc, &phone).await;
    assert_eq!(s.pc_minor(), PROTO_MINOR);
    assert_eq!(PROTO_MINOR, 2);
}

/// Minor-1 phone -> minor-1 PC: the event reaches the sink and is not counted as dropped.
#[tokio::test]
async fn mic_event_reaches_the_sink_of_a_minor_1_pc() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, mut s) = connect(&pc, &phone).await;
    s.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut s, ModState::Open).await;
    assert!(
        s.mic_sender()
            .send_event(&sensor_event(7), BytesMut::zeroed(MIC_EVENT_LEN))
            .unwrap(),
        "sent"
    );
    s.send_mic(mic_frame(0)).unwrap();
    assert!(eventually(SHORT, || sink_events(&pc.sink).len() == 1).await);
    assert_eq!(sink_events(&pc.sink), vec![sensor_event(7)]);
    assert!(eventually(SHORT, || sink_seqs(&pc.sink) == vec![0]).await);
    assert_eq!(pc.server.dropped_datagrams(), 0);
}

/// A Mic kind this PC does not know (a newer phone, sent raw: `MicSender` cannot send it):
/// dropped and counted, never handed on, and the stream goes on.
#[tokio::test]
async fn unknown_mic_kind_is_dropped_and_counted() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, conn, _ctl, _) = raw_streaming(&pc, &phone, 1).await;
    conn.send_datagram_wait(Bytes::from_static(&[1, 2, 9, 9, 9]))
        .await
        .unwrap();
    assert!(eventually(SHORT, || pc.server.dropped_datagrams() == 1).await);
    conn.send_datagram_wait(mic_frame(0)).await.unwrap();
    assert!(eventually(SHORT, || sink_seqs(&pc.sink) == vec![0]).await);
    assert_eq!(
        pc.sink
            .get(|r| r.datagrams.iter().filter(|(d, _)| d[..2] == [1, 2]).count()),
        0
    );
}

/// Minor-1 phone -> minor-0 PC (a fake PC that says `Hello { minor: 0 }`): the phone reports
/// minor 0 and never sends it a MicEvent; its audio still flows.
#[tokio::test]
async fn minor_0_pc_never_receives_mic_events() {
    let phone = Identity::generate().unwrap();
    let pc_id = Identity::generate().unwrap();
    let trust = Arc::new(TrustState::new(trusted(&[&phone])));
    let cfg = pcphonic_transport::server_config(
        &pc_id,
        Arc::clone(&trust),
        pcphonic_transport::Congestion::Floor,
    )
    .unwrap();
    let ep = pcphonic_transport::make_endpoint(
        std::net::UdpSocket::bind("127.0.0.1:0").unwrap(),
        Some(cfg),
    )
    .unwrap();
    let port = ep.local_addr().unwrap().port();
    let server = ep.clone();
    let fake = tokio::spawn(async move {
        let conn = server.accept().await.unwrap().await.unwrap();
        let (send, recv) = conn.accept_bi().await.unwrap();
        let mut ctl = ControlStream::new(send, recv);
        assert!(matches!(ctl.recv().await, Ok(Some(ControlMsg::Hello(_)))));
        ctl.send(&ControlMsg::Hello(Hello {
            minor: 0,
            app_version: "0.2.0".into(),
            name: "OLD-PC".into(),
            modules: 0b11,
        }))
        .await
        .unwrap();
        // Every datagram until the phone's Mic frame: none may be a MicEvent.
        let mut kinds = Vec::new();
        loop {
            let dg = conn.read_datagram().await.unwrap();
            kinds.push([dg[0], dg[1]]);
            if dg[..2] == [1, 0] {
                return kinds;
            }
        }
    });
    let target = PcTarget {
        fp: pc_id.fingerprint(),
        majors: None,
    };
    let ep_phone = phone_endpoint(&phone);
    let s = ep_phone.connect_addr(&target, addr(port)).await.unwrap();
    assert_eq!(s.pc_minor(), 0);
    for seq in 0..3 {
        let sender = s.mic_sender();
        assert!(!sender.takes_events());
        let sent = sender.send_event(&sensor_event(seq), BytesMut::zeroed(MIC_EVENT_LEN));
        assert!(!sent.unwrap(), "gated");
    }
    s.send_mic(mic_frame(0)).unwrap();
    let kinds = tokio::time::timeout(SHORT, fake)
        .await
        .expect("the fake PC got the Mic frame")
        .unwrap();
    assert_eq!(kinds, vec![[1, 0]], "only the Mic frame");
}

/// Minor-0 phone (a raw client that says `Hello { minor: 0 }`) -> today's PC: the PC says its
/// minor, and the old phone's audio reaches the sink as before.
#[tokio::test]
async fn minor_0_phone_streams_to_a_minor_1_pc() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, conn, _ctl, pc_minor) = raw_streaming(&pc, &phone, 0).await;
    assert_eq!(pc_minor, PROTO_MINOR);
    for seq in 0..5 {
        conn.send_datagram_wait(mic_frame(seq)).await.unwrap();
    }
    assert!(eventually(SHORT, || sink_seqs(&pc.sink).len() == 5).await);
    assert_eq!(pc.server.dropped_datagrams(), 0);
    assert!(sink_events(&pc.sink).is_empty());
}

/// A raw phone connection that said `Hello { minor }` and has the Mic open; returns the PC's
/// minor too. Keep the control stream alive while streaming.
async fn raw_streaming(
    pc: &Pc,
    phone: &Identity,
    minor: u8,
) -> (quinn::Endpoint, quinn::Connection, ControlStream, u8) {
    let (ep, conn) = raw_connection(pc, phone).await;
    let (send, recv) = conn.open_bi().await.unwrap();
    let mut ctl = ControlStream::new(send, recv);
    ctl.send(&ControlMsg::Hello(Hello {
        minor,
        app_version: "0.2.0".into(),
        name: "x".into(),
        modules: 0b11,
    }))
    .await
    .unwrap();
    let pc_minor = match ctl.recv().await.unwrap() {
        Some(ControlMsg::Hello(h)) => h.minor,
        other => panic!("expected the PC's Hello, got {other:?}"),
    };
    ctl.send(&ControlMsg::ModuleOpen(mic_open())).await.unwrap();
    loop {
        match ctl.recv().await.unwrap() {
            Some(ControlMsg::ModuleState { state, .. }) => {
                assert_eq!(state, ModState::Open);
                break;
            }
            Some(_) => continue,
            None => panic!("stream ended"),
        }
    }
    (ep, conn, ctl, pc_minor)
}

/// `MicSender::send_frame` sends Mic frames only: a MicEvent (or anything else) cannot bypass
/// the gate through it.
#[tokio::test]
async fn mic_sender_refuses_anything_but_a_frame() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, s) = connect(&pc, &phone).await;
    let sender = s.mic_sender();
    assert_eq!(sender.pc_minor(), PROTO_MINOR);
    let mut ev = [0u8; MIC_EVENT_LEN];
    let n = pcphonic_proto::datagram::encode_mic_event(&sensor_event(1), &mut ev).unwrap();
    for dg in [
        Bytes::copy_from_slice(&ev[..n]),
        Bytes::from_static(&[0, 1, 0, 0]),
        Bytes::from_static(&[1]),
        Bytes::new(),
    ] {
        assert!(matches!(
            sender.send_frame(dg.clone()),
            Err(pcphonic_transport::MicSendError::NotAFrame)
        ));
        assert!(matches!(
            s.send_mic(dg),
            Err(pcphonic_transport::MicSendError::NotAFrame)
        ));
    }
}

// ---------------------------------------------------------------------------------------------
// Pose (minor 2): PoseWanted, PoseSample, PhoneShape
// ---------------------------------------------------------------------------------------------

fn pose_sample(seq: u16) -> PoseSample {
    PoseSample {
        seq,
        capture_time_us: 7_000 + u64::from(seq),
        quat: [16_384, 0, -5, 9],
        motion: 3,
        flags: pose_flags::NEAR,
    }
}

/// Server events within `within` that `pick` keeps.
async fn server_events<T>(
    pc: &mut Pc,
    within: Duration,
    mut pick: impl FnMut(ServerEvent) -> Option<T>,
) -> Vec<T> {
    let end = tokio::time::Instant::now() + within;
    let mut out = Vec::new();
    while let Ok(Some(e)) = tokio::time::timeout_at(end, pc.events.recv()).await {
        if let Some(t) = pick(e) {
            out.push(t);
        }
    }
    out
}

fn as_pose(e: ServerEvent) -> Option<PoseSample> {
    match e {
        ServerEvent::PoseSample { sample, .. } => Some(sample),
        _ => None,
    }
}

/// The next server event `pick` keeps, within `within`.
async fn server_event<T>(
    pc: &mut Pc,
    within: Duration,
    mut pick: impl FnMut(ServerEvent) -> Option<T>,
) -> Option<T> {
    let end = tokio::time::Instant::now() + within;
    while let Ok(Some(e)) = tokio::time::timeout_at(end, pc.events.recv()).await {
        if let Some(t) = pick(e) {
            return Some(t);
        }
    }
    None
}

#[tokio::test]
async fn both_sides_advertise_pose_with_minor_2() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, conn) = raw_connection(&pc, &phone).await;
    let (send, recv) = conn.open_bi().await.unwrap();
    let mut ctl = ControlStream::new(send, recv);
    ctl.send(&raw_hello(2, 0b10_0011)).await.unwrap();
    let Some(ControlMsg::Hello(h)) = ctl.recv().await.unwrap() else {
        panic!("expected the PC's Hello");
    };
    assert_eq!(h.minor, 2);
    assert_ne!(
        h.modules & (1 << ModuleId::Pose as u32),
        0,
        "PC advertises Pose"
    );
}

#[tokio::test]
async fn pose_samples_reach_the_server() {
    let phone = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, s) = connect(&pc, &phone).await;
    pc.server.set_pose_wanted(true);
    assert!(
        eventually(SHORT, || s.pose_wanted()).await,
        "PoseWanted reached the phone"
    );
    for seq in 0..3 {
        let sent = s.send_pose(&pose_sample(seq), BytesMut::zeroed(POSE_SAMPLE_LEN));
        assert!(sent.unwrap(), "sent");
    }
    let got = server_events(&mut pc, Duration::from_millis(500), as_pose).await;
    assert_eq!(got, (0..3).map(pose_sample).collect::<Vec<_>>());
    assert_eq!(pc.server.dropped_datagrams(), 0);
    // Pose never goes to the Mic sink.
    assert!(pc.sink.get(|r| r.datagrams.iter().all(|(d, _)| d[0] != 5)));
}

#[tokio::test]
async fn pose_not_sent_until_wanted() {
    let phone = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, s) = connect(&pc, &phone).await;
    assert!(!s.pose_wanted(), "a new connection starts at false");
    let sent = s.send_pose(&pose_sample(1), BytesMut::zeroed(POSE_SAMPLE_LEN));
    assert!(!sent.unwrap(), "not wanted: nothing sent");
    pc.server.set_pose_wanted(true);
    assert!(eventually(SHORT, || s.pose_wanted()).await);
    pc.server.set_pose_wanted(false);
    assert!(eventually(SHORT, || !s.pose_wanted()).await);
    let sent = s.send_pose(&pose_sample(2), BytesMut::zeroed(POSE_SAMPLE_LEN));
    assert!(!sent.unwrap(), "no longer wanted: nothing sent");
    let got = server_events(&mut pc, Duration::from_millis(300), as_pose).await;
    assert!(got.is_empty(), "{got:?}");
}

#[tokio::test]
async fn pose_wanted_resent_on_reconnect() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, s) = connect(&pc, &phone).await;
    pc.server.set_pose_wanted(true);
    assert!(eventually(SHORT, || s.pose_wanted()).await);
    s.close(ByeReason::UserStopped).await;
    // A new connection hears it again without another call.
    let (_ep2, s2) = connect(&pc, &phone).await;
    assert!(eventually(SHORT, || s2.pose_wanted()).await);
    // A replacement connection too (wifi -> cable).
    let (_ep3, s3) = connect(&pc, &phone).await;
    assert!(eventually(SHORT, || s3.pose_wanted()).await);
}

/// A minor-1 phone (and a minor-2 phone that does not advertise Pose) never receives
/// `PoseWanted`; `set_pose_wanted` is not an error.
#[tokio::test]
async fn old_phone_gets_no_pose_wanted() {
    for (minor, modules) in [(1, 0b11), (2, 0b11)] {
        let phone = Identity::generate().unwrap();
        let pc = start_pc(trusted(&[&phone]), |_| {});
        pc.server.set_pose_wanted(true);
        let (_ep, conn) = raw_connection(&pc, &phone).await;
        let (send, recv) = conn.open_bi().await.unwrap();
        let mut ctl = ControlStream::new(send, recv);
        ctl.send(&raw_hello(minor, modules)).await.unwrap();
        pc.server.set_pose_wanted(false);
        pc.server.set_pose_wanted(true);
        let mut seen = Vec::new();
        let end = tokio::time::Instant::now() + Duration::from_millis(500);
        while let Ok(Ok(Some(msg))) = tokio::time::timeout_at(end, ctl.recv()).await {
            seen.push(msg);
        }
        assert!(
            matches!(seen.first(), Some(ControlMsg::Hello(_))),
            "{seen:?}"
        );
        assert!(
            !seen
                .iter()
                .any(|m| matches!(m, ControlMsg::PoseWanted { .. })),
            "minor {minor}, modules {modules:#b}: {seen:?}"
        );
    }
}

#[tokio::test]
async fn phone_shape_reaches_the_server() {
    let phone = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, mut s) = connect(&pc, &phone).await;
    assert!(s.send_shape("Xiaomi 2407FPN8EG", 700, 1550).await.unwrap());
    let shape = server_event(&mut pc, SHORT, |e| match e {
        ServerEvent::PhoneShape {
            fp,
            model,
            screen_w,
            screen_h,
        } => Some((fp, model, screen_w, screen_h)),
        _ => None,
    })
    .await;
    assert_eq!(
        shape,
        Some((
            phone.fingerprint(),
            "Xiaomi 2407FPN8EG".to_owned(),
            700,
            1550
        ))
    );
    let text = format!(
        "{:?}",
        ServerEvent::PhoneShape {
            fp: [0xab; 32],
            model: "Xiaomi 2407FPN8EG".into(),
            screen_w: 700,
            screen_h: 1550
        }
    );
    assert!(!text.contains("Xiaomi") && !text.contains("ab"), "{text}");
}

/// A model longer than 48 bytes is cut on a character boundary, not refused.
#[tokio::test]
async fn long_phone_model_is_truncated() {
    let phone = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, mut s) = connect(&pc, &phone).await;
    let long = "é".repeat(30);
    assert!(s.send_shape(&long, 0, 0).await.unwrap());
    let model = server_event(&mut pc, SHORT, |e| match e {
        ServerEvent::PhoneShape { model, .. } => Some(model),
        _ => None,
    })
    .await
    .unwrap();
    assert_eq!(model, "é".repeat(24));
}

/// Minor-2 phone -> minor-1 PC (a fake PC): no Pose, no PhoneShape, even if the old PC
/// misbehaves and sends `PoseWanted`; its audio still flows.
#[tokio::test]
async fn minor_1_pc_never_receives_pose_or_shape() {
    let phone = Identity::generate().unwrap();
    let pc_id = Identity::generate().unwrap();
    let trust = Arc::new(TrustState::new(trusted(&[&phone])));
    let cfg = pcphonic_transport::server_config(
        &pc_id,
        Arc::clone(&trust),
        pcphonic_transport::Congestion::Floor,
    )
    .unwrap();
    let ep = pcphonic_transport::make_endpoint(
        std::net::UdpSocket::bind("127.0.0.1:0").unwrap(),
        Some(cfg),
    )
    .unwrap();
    let port = ep.local_addr().unwrap().port();
    let server = ep.clone();
    let fake = tokio::spawn(async move {
        let conn = server.accept().await.unwrap().await.unwrap();
        let (send, recv) = conn.accept_bi().await.unwrap();
        let mut ctl = ControlStream::new(send, recv);
        assert!(matches!(ctl.recv().await, Ok(Some(ControlMsg::Hello(_)))));
        ctl.send(&ControlMsg::Hello(Hello {
            minor: 1,
            app_version: "0.2.0".into(),
            name: "OLD-PC".into(),
            modules: 0b10_0011,
        }))
        .await
        .unwrap();
        ctl.send(&ControlMsg::PoseWanted { on: true })
            .await
            .unwrap();
        let mut kinds = Vec::new();
        loop {
            let dg = conn.read_datagram().await.unwrap();
            kinds.push([dg[0], dg[1]]);
            if dg[..2] == [1, 0] {
                break;
            }
        }
        // Nothing but the Hello on the control stream.
        let mut msgs = Vec::new();
        let end = tokio::time::Instant::now() + Duration::from_millis(200);
        while let Ok(Ok(Some(m))) = tokio::time::timeout_at(end, ctl.recv()).await {
            msgs.push(m);
        }
        (kinds, msgs)
    });
    let target = PcTarget {
        fp: pc_id.fingerprint(),
        majors: None,
    };
    let ep_phone = phone_endpoint(&phone);
    let mut s = ep_phone.connect_addr(&target, addr(port)).await.unwrap();
    assert_eq!(s.pc_minor(), 1);
    assert!(!s.send_shape("Pixel 8", 1, 1).await.unwrap(), "gated");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let sent = s.send_pose(&pose_sample(1), BytesMut::zeroed(POSE_SAMPLE_LEN));
    assert!(!sent.unwrap(), "gated");
    s.send_mic(mic_frame(0)).unwrap();
    let (kinds, msgs) = tokio::time::timeout(SHORT, fake)
        .await
        .expect("the fake PC got the Mic frame")
        .unwrap();
    assert_eq!(kinds, vec![[1, 0]], "only the Mic frame");
    assert!(msgs.is_empty(), "{msgs:?}");
}

/// A Pose datagram from a phone that did not negotiate Pose is dropped and counted.
#[tokio::test]
async fn pose_from_an_old_phone_is_dropped() {
    let phone = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, conn, _ctl, _) = raw_streaming(&pc, &phone, 1).await;
    let mut buf = [0u8; POSE_SAMPLE_LEN];
    let n = encode_pose(&pose_sample(1), &mut buf).unwrap();
    conn.send_datagram_wait(Bytes::copy_from_slice(&buf[..n]))
        .await
        .unwrap();
    assert!(eventually(SHORT, || pc.server.dropped_datagrams() == 1).await);
    let got = server_events(&mut pc, Duration::from_millis(200), as_pose).await;
    assert!(got.is_empty());
}

fn raw_hello(minor: u8, modules: u32) -> ControlMsg {
    ControlMsg::Hello(Hello {
        minor,
        app_version: "0.2.0".into(),
        name: "x".into(),
        modules,
    })
}

/// A Pose phone that sends samples the PC did not ask for (a raw client ignoring the rule): they
/// are dropped and counted, never handed on; once wanted they arrive.
#[tokio::test]
async fn unwanted_pose_is_dropped() {
    let phone = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, conn) = raw_connection(&pc, &phone).await;
    let (send, recv) = conn.open_bi().await.unwrap();
    let mut ctl = ControlStream::new(send, recv);
    ctl.send(&raw_hello(2, 0b10_0011)).await.unwrap();
    assert!(matches!(
        ctl.recv().await.unwrap(),
        Some(ControlMsg::Hello(_))
    ));
    let mut buf = [0u8; POSE_SAMPLE_LEN];
    let n = encode_pose(&pose_sample(1), &mut buf).unwrap();
    let dg = Bytes::copy_from_slice(&buf[..n]);
    conn.send_datagram_wait(dg.clone()).await.unwrap();
    assert!(eventually(SHORT, || pc.server.dropped_datagrams() == 1).await);
    pc.server.set_pose_wanted(true);
    loop {
        match ctl.recv().await.unwrap() {
            Some(ControlMsg::PoseWanted { on: true }) => break,
            Some(_) => continue,
            None => panic!("stream ended"),
        }
    }
    conn.send_datagram_wait(dg).await.unwrap();
    let got = server_event(&mut pc, SHORT, as_pose).await;
    assert_eq!(got, Some(pose_sample(1)));
    assert_eq!(pc.server.dropped_datagrams(), 1);
}

/// Every Pose event says which phone it came from.
#[tokio::test]
async fn pose_events_name_the_phone() {
    let phone = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, s) = connect(&pc, &phone).await;
    pc.server.set_pose_wanted(true);
    assert!(eventually(SHORT, || s.pose_wanted()).await);
    let sent = s.send_pose(&pose_sample(4), BytesMut::zeroed(POSE_SAMPLE_LEN));
    assert!(sent.unwrap());
    let got = server_event(&mut pc, SHORT, |e| match e {
        ServerEvent::PoseSample { fp, sample } => Some((fp, sample)),
        _ => None,
    })
    .await;
    assert_eq!(got, Some((phone.fingerprint(), pose_sample(4))));
    let text = format!(
        "{:?}",
        ServerEvent::PoseSample {
            fp: [0xab; 32],
            sample: pose_sample(4)
        }
    );
    assert!(!text.contains("ab, ") && !text.contains("171"), "{text}");
}

/// A phone with no motion sensor answers `ModuleState{Pose, Unsupported}`: the PC hears it as
/// `PoseUnsupported` for that phone.
#[tokio::test]
async fn pose_unsupported_reaches_the_server() {
    let phone = Identity::generate().unwrap();
    let mut pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, conn) = raw_connection(&pc, &phone).await;
    let (send, recv) = conn.open_bi().await.unwrap();
    let mut ctl = ControlStream::new(send, recv);
    ctl.send(&raw_hello(2, 0b10_0011)).await.unwrap();
    assert!(matches!(
        ctl.recv().await.unwrap(),
        Some(ControlMsg::Hello(_))
    ));
    ctl.send(&ControlMsg::ModuleState {
        module: ModuleId::Pose as u8,
        state: ModState::Unsupported,
    })
    .await
    .unwrap();
    let got = server_event(&mut pc, SHORT, |e| match e {
        ServerEvent::PoseUnsupported { fp } => Some(fp),
        _ => None,
    })
    .await;
    assert_eq!(got, Some(phone.fingerprint()));
    assert!(!format!("{:?}", ServerEvent::PoseUnsupported { fp: [0xab; 32] }).contains("ab"));
}

/// The local address the Mic owner's connection reached the PC on (for the route icon): none
/// before a phone owns the Mic, the loopback address here (the IPv4 one, not its IPv6-mapped
/// form on the dual-stack socket).
#[tokio::test]
async fn mic_local_ip_is_the_address_the_owner_reached() {
    let phone = Identity::generate().unwrap();
    let pc = start_pc(trusted(&[&phone]), |_| {});
    let (_ep, mut s) = connect(&pc, &phone).await;
    assert_eq!(pc.server.mic_local_ip(), None, "nobody owns the Mic yet");
    s.open_mic(mic_open()).await.unwrap();
    expect_mic(&mut s, ModState::Open).await;
    assert_eq!(
        pc.server.mic_local_ip(),
        Some(std::net::IpAddr::from([127, 0, 0, 1]))
    );
    s.close_mic().await;
    assert!(
        eventually(SHORT, || pc.server.mic_local_ip().is_none()).await,
        "the Mic is free again"
    );
}
