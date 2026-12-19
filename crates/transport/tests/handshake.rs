//! QUIC handshakes between two in-process endpoints on 127.0.0.1 (spec §3.3, §4.1, §4.3).

// A test crate: its helpers (outside `#[test]` functions) may unwrap too.
#![allow(clippy::unwrap_used)]

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pcphonic_proto::{ByeReason, ControlMsg, Hello, ModState, ModuleOpen, PairCode, encode_frame};
use pcphonic_transport::congestion::{FLOOR_WINDOW, FloorController, FloorFactory};
use pcphonic_transport::{
    Congestion, ControlStream, Identity, PairingWindow, SERVER_NAME, TransportError, TrustList,
    TrustState, TrustedPhone, WindowTiming, client_config, make_endpoint, server_config,
    transport_config,
};
use quinn::congestion::{Controller, CubicConfig};
use quinn::{Connection, Endpoint};

const DEADLINE: Duration = Duration::from_secs(5);

struct Pair {
    pc: Identity,
    phone: Identity,
    trust: Arc<TrustState>,
    server: Endpoint,
    server_addr: SocketAddr,
    client: Endpoint,
}

fn trusted(fp: [u8; 32]) -> TrustList {
    let mut list = TrustList::default();
    list.add(TrustedPhone {
        fp,
        name: "phone".into(),
        paired_at: 1,
        last_seen: 1,
    });
    list
}

fn loopback_socket() -> UdpSocket {
    UdpSocket::bind("127.0.0.1:0").unwrap()
}

/// A PC server and a phone client endpoint; the phone is trusted when `trust_phone`.
fn setup(trust_phone: bool, cc: Congestion) -> Pair {
    let pc = Identity::generate().unwrap();
    let phone = Identity::generate().unwrap();
    let list = if trust_phone {
        trusted(phone.fingerprint())
    } else {
        TrustList::default()
    };
    let trust = Arc::new(TrustState::new(list));
    let sc = server_config(&pc, Arc::clone(&trust), cc).unwrap();
    let server = make_endpoint(loopback_socket(), Some(sc)).unwrap();
    let server_addr = server.local_addr().unwrap();
    let client = make_endpoint(loopback_socket(), None).unwrap();
    Pair {
        pc,
        phone,
        trust,
        server,
        server_addr,
        client,
    }
}

/// Accepts one connection on the server, with a deadline.
async fn accept(server: &Endpoint) -> Result<Connection, quinn::ConnectionError> {
    let incoming = tokio::time::timeout(DEADLINE, server.accept())
        .await
        .expect("no incoming connection")
        .expect("endpoint closed");
    tokio::time::timeout(DEADLINE, incoming)
        .await
        .expect("server handshake hung")
}

/// Connects the phone with `cfg`; `Err` if the handshake fails on the phone's side.
async fn connect(p: &Pair, cfg: quinn::ClientConfig) -> Result<Connection, quinn::ConnectionError> {
    let connecting = p
        .client
        .connect_with(cfg, p.server_addr, SERVER_NAME)
        .unwrap();
    tokio::time::timeout(DEADLINE, connecting)
        .await
        .expect("client handshake hung")
}

/// Both ends of an established, mutually authenticated connection.
async fn connected(p: &Pair, cc: Congestion) -> (Connection, Connection, Arc<AtomicBool>) {
    let (cfg, flag) = client_config(&p.phone, p.pc.fingerprint(), cc).unwrap();
    let (client, server) = tokio::join!(connect(p, cfg), accept(&p.server));
    (client.unwrap(), server.unwrap(), flag)
}

fn alpn(conn: &Connection) -> Option<Vec<u8>> {
    conn.handshake_data()?
        .downcast::<quinn::crypto::rustls::HandshakeData>()
        .ok()?
        .protocol
}

/// The certificate the peer presented on `conn`.
fn peer_cert(conn: &Connection) -> Vec<u8> {
    let certs = conn
        .peer_identity()
        .unwrap()
        .downcast::<Vec<rustls::pki_types::CertificateDer<'static>>>()
        .unwrap();
    assert_eq!(certs.len(), 1);
    certs[0].to_vec()
}

/// One server-to-client round of application data: by then the client has processed every
/// post-handshake TLS message (session tickets included, had the server sent any).
async fn settle(client: &Connection, server: &Connection) {
    let mut send = server.open_uni().await.unwrap();
    send.write_all(b"x").await.unwrap();
    send.finish().unwrap();
    let mut recv = client.accept_uni().await.unwrap();
    assert_eq!(recv.read_to_end(8).await.unwrap(), b"x");
}

/// Waits until the connection is closed and says whether it was (i.e. did not stay up).
async fn closes(conn: &Connection) -> bool {
    tokio::time::timeout(DEADLINE, conn.closed()).await.is_ok()
}

#[tokio::test]
async fn pinned_handshake_succeeds_and_alpn_is_pcphonic_2() {
    let p = setup(true, Congestion::Floor);
    let (client, server, flag) = connected(&p, Congestion::Floor).await;
    assert!(flag.load(Ordering::SeqCst), "server not marked verified");
    assert_eq!(alpn(&client).as_deref(), Some(&b"pcphonic/2"[..]));
    assert_eq!(alpn(&server).as_deref(), Some(&b"pcphonic/2"[..]));
    // Each side sees exactly the other's pinned certificate.
    assert_eq!(peer_cert(&server), p.phone.cert_der());
    assert_eq!(peer_cert(&client), p.pc.cert_der());
}

#[tokio::test]
async fn wrong_pinned_fp_fails_and_flag_stays_false() {
    let p = setup(true, Congestion::Floor);
    let other = Identity::generate().unwrap();
    let (cfg, flag) = client_config(&p.phone, other.fingerprint(), Congestion::Floor).unwrap();
    let (client, server) = tokio::join!(connect(&p, cfg), accept(&p.server));
    assert!(client.is_err());
    assert!(server.is_err());
    assert!(!flag.load(Ordering::SeqCst));
}

#[tokio::test]
async fn unknown_client_rejected_without_window() {
    let p = setup(false, Congestion::Floor);
    let (cfg, flag) = client_config(&p.phone, p.pc.fingerprint(), Congestion::Floor).unwrap();
    let (client, server) = tokio::join!(connect(&p, cfg), accept(&p.server));
    assert!(server.is_err(), "server accepted an unknown phone");
    // In TLS 1.3 the client may finish before the server judges its certificate: then the
    // connection is closed right after.
    if let Ok(conn) = client {
        assert!(closes(&conn).await);
    }
    // The genuine PC proved its key before refusing: the phone can tell "forgotten" apart
    // from "someone else" (spec §3.5).
    assert!(flag.load(Ordering::SeqCst));
}

#[tokio::test]
async fn unknown_client_accepted_with_window() {
    let p = setup(false, Congestion::Floor);
    p.trust
        .with_window(|w| *w = Some(PairingWindow::open(Instant::now(), WindowTiming::DEFAULT)));
    let (_client, server, flag) = connected(&p, Congestion::Floor).await;
    assert!(flag.load(Ordering::SeqCst));
    assert_eq!(peer_cert(&server), p.phone.cert_der());
}

#[tokio::test]
async fn revoked_phone_cannot_resume_a_session() {
    let p = setup(true, Congestion::Floor);
    let (cfg, _) = client_config(&p.phone, p.pc.fingerprint(), Congestion::Floor).unwrap();
    let (client, server) = tokio::join!(connect(&p, cfg.clone()), accept(&p.server));
    let (client, server) = (client.unwrap(), server.unwrap());
    settle(&client, &server).await;
    client.close(0u32.into(), b"");
    drop(server);
    p.client.wait_idle().await;

    // Forget the phone. With TLS session resumption the second handshake would skip the
    // certificate check; it must not.
    p.trust.replace_list(TrustList::default());
    let (client, server) = tokio::join!(connect(&p, cfg), accept(&p.server));
    assert!(server.is_err(), "a forgotten phone got back in");
    if let Ok(conn) = client {
        assert!(closes(&conn).await);
    }
}

#[tokio::test]
async fn no_0rtt_offered() {
    let p = setup(true, Congestion::Floor);
    let (cfg, _) = client_config(&p.phone, p.pc.fingerprint(), Congestion::Floor).unwrap();
    // A first full handshake: had the server issued a ticket, the second could try 0-RTT.
    let (client, server) = tokio::join!(connect(&p, cfg.clone()), accept(&p.server));
    let (client, server) = (client.unwrap(), server.unwrap());
    settle(&client, &server).await;
    client.close(0u32.into(), b"");
    drop(server);
    p.client.wait_idle().await;

    let connecting = p
        .client
        .connect_with(cfg, p.server_addr, SERVER_NAME)
        .unwrap();
    let Err(connecting) = connecting.into_0rtt() else {
        panic!("0-RTT was offered");
    };
    let (client, server) = tokio::join!(
        tokio::time::timeout(DEADLINE, connecting),
        accept(&p.server)
    );
    client.unwrap().unwrap();
    server.unwrap();
}

fn all_messages() -> Vec<ControlMsg> {
    vec![
        ControlMsg::Hello(Hello {
            minor: 0,
            app_version: "0.1.0".into(),
            name: "Pixel 8".into(),
            modules: 0b11,
        }),
        ControlMsg::PairRequest { token: [7; 16] },
        ControlMsg::PairResult {
            code: PairCode::Ok,
            pc_name: Some("DESKTOP".into()),
        },
        ControlMsg::PairResult {
            code: PairCode::Expired,
            pc_name: None,
        },
        ControlMsg::ModuleOpen(ModuleOpen {
            module: 1,
            sample_rate: 48_000,
            samples_per_frame: 480,
            codec: 0,
        }),
        ControlMsg::ModuleState {
            module: 1,
            state: ModState::Busy,
        },
        ControlMsg::Bye(ByeReason::Replaced),
        ControlMsg::Addresses {
            port: 47801,
            addrs: vec!["192.168.1.20".parse().unwrap(), "fd00::5".parse().unwrap()],
        },
    ]
}

#[tokio::test]
async fn control_stream_round_trips_all_messages() {
    let p = setup(true, Congestion::Floor);
    let (client, server, _) = connected(&p, Congestion::Floor).await;
    let (send, recv) = client.open_bi().await.unwrap();
    let mut phone = ControlStream::new(send, recv);
    for m in all_messages() {
        phone.send(&m).await.unwrap();
    }

    let (send, recv) = server.accept_bi().await.unwrap();
    let mut pc = ControlStream::new(send, recv);
    for want in all_messages() {
        assert_eq!(pc.recv().await.unwrap(), Some(want));
    }
    assert_eq!(pc.unknown_count(), 0);

    // And back the other way.
    pc.send(&ControlMsg::Bye(ByeReason::PcStopping))
        .await
        .unwrap();
    assert_eq!(
        phone.recv().await.unwrap(),
        Some(ControlMsg::Bye(ByeReason::PcStopping))
    );

    // A finished stream reads as `None`.
    phone.finish().unwrap();
    assert_eq!(pc.recv().await.unwrap(), None);
}

#[tokio::test]
async fn control_stream_handles_many_frames_in_one_write() {
    let p = setup(true, Congestion::Floor);
    let (client, server, _) = connected(&p, Congestion::Floor).await;
    let (mut send, _recv) = client.open_bi().await.unwrap();
    let mut bytes = Vec::new();
    for _ in 0..50 {
        for m in all_messages() {
            encode_frame(&m, &mut bytes).unwrap();
        }
    }
    send.write_all(&bytes).await.unwrap();
    send.finish().unwrap();

    let (send, recv) = server.accept_bi().await.unwrap();
    let mut pc = ControlStream::new(send, recv);
    for _ in 0..50 {
        for want in all_messages() {
            assert_eq!(pc.recv().await.unwrap(), Some(want));
        }
    }
    assert_eq!(pc.recv().await.unwrap(), None);
}

#[tokio::test]
async fn control_stream_skips_unknown_type() {
    let p = setup(true, Congestion::Floor);
    let (client, server, _) = connected(&p, Congestion::Floor).await;
    let (mut send, _recv) = client.open_bi().await.unwrap();
    // A message type from a future minor (99) with a 3-byte TLV body, then a known one.
    let mut bytes = vec![3, 0, 99, 1, 1, 0xaa];
    encode_frame(&ControlMsg::Bye(ByeReason::UserStopped), &mut bytes).unwrap();
    send.write_all(&bytes).await.unwrap();

    let (send, recv) = server.accept_bi().await.unwrap();
    let mut pc = ControlStream::new(send, recv);
    assert_eq!(
        pc.recv().await.unwrap(),
        Some(ControlMsg::Bye(ByeReason::UserStopped))
    );
    assert_eq!(pc.unknown_count(), 1);
}

#[tokio::test]
async fn control_stream_rejects_oversize_frame() {
    let p = setup(true, Congestion::Floor);
    let (client, server, _) = connected(&p, Congestion::Floor).await;
    let (mut send, _recv) = client.open_bi().await.unwrap();
    // Length 4097: rejected from the header alone, before the body arrives.
    send.write_all(&[0x01, 0x10, 1]).await.unwrap();

    let (send, recv) = server.accept_bi().await.unwrap();
    let mut pc = ControlStream::new(send, recv);
    assert!(matches!(pc.recv().await, Err(TransportError::Control(_))));
}

#[tokio::test]
async fn control_stream_cut_mid_frame_is_an_error() {
    let p = setup(true, Congestion::Floor);
    let (client, server, _) = connected(&p, Congestion::Floor).await;
    let (mut send, _recv) = client.open_bi().await.unwrap();
    let mut bytes = Vec::new();
    encode_frame(&ControlMsg::Bye(ByeReason::UserStopped), &mut bytes).unwrap();
    bytes.pop();
    send.write_all(&bytes).await.unwrap();
    send.finish().unwrap();

    let (send, recv) = server.accept_bi().await.unwrap();
    let mut pc = ControlStream::new(send, recv);
    assert!(matches!(
        pc.recv().await,
        Err(TransportError::ControlTruncated)
    ));
}

#[tokio::test]
async fn floor_controller_is_installed_on_both_sides() {
    let p = setup(true, Congestion::Floor);
    let (client, server, _) = connected(&p, Congestion::Floor).await;
    for conn in [client, server] {
        let state = conn.congestion_state();
        // Fresh connection: Cubic is at its initial window (14 720 bytes), under the floor.
        assert!(state.initial_window() < FLOOR_WINDOW);
        assert_eq!(state.window(), FLOOR_WINDOW);
        let fc = state
            .into_any()
            .downcast::<FloorController>()
            .expect("the floor controller is installed");
        assert_eq!(fc.floor(), FLOOR_WINDOW);
    }
}

/// Bulk data on a real connection: the acks grow Cubic past the floor, and the controller then
/// reports Cubic's window unchanged (spec §2.a: bulk modules still get Cubic above the floor).
///
/// Cubic only grows on acks for data that was congestion-blocked (quinn passes `app_limited`
/// otherwise). On loopback the RTT is ~1 ms, so a 64 KiB window is rarely the bottleneck; a
/// 16 KiB floor (just above Cubic's 14 720-byte initial window) is, which makes the growth
/// deterministic here. The production floor is checked in the unit tests and above.
#[tokio::test]
async fn floor_forwards_growth_above_floor_under_real_acks() {
    const SMALL_FLOOR: u64 = 16 * 1024;
    let p = setup(true, Congestion::Floor);
    let (mut cfg, _) = client_config(&p.phone, p.pc.fingerprint(), Congestion::Floor).unwrap();
    let mut transport = transport_config(Congestion::Floor);
    transport.congestion_controller_factory(Arc::new(FloorFactory::new(
        CubicConfig::default(),
        SMALL_FLOOR,
    )));
    cfg.transport_config(Arc::new(transport));
    let (client, server) = tokio::join!(connect(&p, cfg), accept(&p.server));
    let (client, server) = (client.unwrap(), server.unwrap());
    assert_eq!(client.congestion_state().window(), SMALL_FLOOR);

    let reader = tokio::spawn(async move {
        let mut recv = server.accept_uni().await.unwrap();
        recv.read_to_end(64 << 20).await.unwrap().len()
    });
    let mut send = client.open_uni().await.unwrap();
    let chunk = vec![0x5a; 64 * 1024];
    for _ in 0..128 {
        send.write_all(&chunk).await.unwrap();
    }
    send.finish().unwrap();
    assert_eq!(reader.await.unwrap(), 128 * 64 * 1024);

    let state = client
        .congestion_state()
        .into_any()
        .downcast::<FloorController>()
        .expect("the floor controller is installed");
    assert!(
        state.inner_window() > SMALL_FLOOR,
        "Cubic did not grow past the floor"
    );
    assert_eq!(state.window(), state.inner_window());
}

#[tokio::test]
async fn default_congestion_is_plain_cubic() {
    let p = setup(true, Congestion::Default);
    let (client, server, _) = connected(&p, Congestion::Default).await;
    for conn in [client, server] {
        assert!(
            conn.congestion_state()
                .into_any()
                .downcast::<quinn::congestion::Cubic>()
                .is_ok()
        );
    }
}

#[tokio::test]
async fn transport_settings_reach_the_connection() {
    let p = setup(true, Congestion::Floor);
    let (client, server, _) = connected(&p, Congestion::Floor).await;
    for conn in [&client, &server] {
        // Datagrams are on and a 10 ms PCM frame (985 bytes) fits at the initial MTU.
        let max = conn.max_datagram_size().expect("datagrams enabled");
        assert!(max >= 985, "max datagram {max}");
    }
    // A datagram travels.
    client
        .send_datagram(bytes::Bytes::from_static(b"\x01\x00hi"))
        .unwrap();
    let got = tokio::time::timeout(DEADLINE, server.read_datagram())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&got[..], b"\x01\x00hi");
}

/// `recv` dropped while waiting (as in a `select!` or a timeout) must not lose or invent bytes.
#[tokio::test]
async fn control_stream_recv_is_cancel_safe() {
    let p = setup(true, Congestion::Floor);
    let (client, server, _) = connected(&p, Congestion::Floor).await;
    let (mut send, _recv) = client.open_bi().await.unwrap();
    let mut first = Vec::new();
    encode_frame(&ControlMsg::Bye(ByeReason::UserStopped), &mut first).unwrap();
    send.write_all(&first).await.unwrap();

    let (pc_send, pc_recv) = server.accept_bi().await.unwrap();
    let mut pc = ControlStream::new(pc_send, pc_recv);
    assert_eq!(
        pc.recv().await.unwrap(),
        Some(ControlMsg::Bye(ByeReason::UserStopped))
    );
    // Nothing in flight: cancel several waiting receives.
    for _ in 0..3 {
        let waited = tokio::time::timeout(Duration::from_millis(20), pc.recv()).await;
        assert!(waited.is_err(), "recv returned with nothing sent");
    }
    // Half a frame arrives, the receive is cancelled, then the rest and more frames.
    let mut frames = Vec::new();
    for m in all_messages() {
        encode_frame(&m, &mut frames).unwrap();
    }
    let (head, tail) = frames.split_at(5);
    send.write_all(head).await.unwrap();
    let waited = tokio::time::timeout(Duration::from_millis(50), pc.recv()).await;
    assert!(waited.is_err(), "a partial frame was returned");
    send.write_all(tail).await.unwrap();
    send.finish().unwrap();
    for want in all_messages() {
        assert_eq!(pc.recv().await.unwrap(), Some(want));
    }
    assert_eq!(pc.recv().await.unwrap(), None);
    assert_eq!(pc.unknown_count(), 0);
}
