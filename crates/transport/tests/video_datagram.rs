//! A full video fragment fits one QUIC datagram on every path (transport video readiness design
//! §1): the payload size of `pcphonic_video` against quinn's limit at the 1 200-byte initial MTU,
//! the floor of every path (MTU discovery never goes below it).

// A test crate: its helpers (outside `#[test]` functions) may unwrap too.
#![allow(clippy::unwrap_used)]

use std::net::UdpSocket;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use pcphonic_proto::game_datagram::{
    GameDatagram, VIDEO_FRAGMENT_HEADER_LEN, VideoFragmentHeader, decode, encode_video_fragment,
};
use pcphonic_transport::config::INITIAL_MTU;
use pcphonic_transport::{
    BASE_MAX_DATAGRAM, Congestion, Identity, SERVER_NAME, TrustList, TrustState, TrustedPhone,
    client_config, make_endpoint, server_config, session_transport_config,
};
use pcphonic_video::MAX_FRAGMENT_PAYLOAD;
use quinn::Connection;

const DEADLINE: Duration = Duration::from_secs(5);

/// A phone → PC connection on 127.0.0.1 with the production transport settings, except MTU
/// discovery, which is off so the path stays at [`INITIAL_MTU`].
async fn connected_at_initial_mtu() -> (Connection, Connection, quinn::Endpoint, quinn::Endpoint) {
    let pc = Identity::generate().unwrap();
    let phone = Identity::generate().unwrap();
    let mut list = TrustList::default();
    list.add(TrustedPhone {
        fp: phone.fingerprint(),
        name: "phone".into(),
        paired_at: 1,
        last_seen: 1,
    });
    let mut sc = server_config(&pc, Arc::new(TrustState::new(list)), Congestion::Floor).unwrap();
    let mut st = session_transport_config(Congestion::Floor, true);
    st.mtu_discovery_config(None);
    sc.transport_config(Arc::new(st));
    let server = make_endpoint(UdpSocket::bind("127.0.0.1:0").unwrap(), Some(sc)).unwrap();
    let addr = server.local_addr().unwrap();
    let client = make_endpoint(UdpSocket::bind("127.0.0.1:0").unwrap(), None).unwrap();
    let (mut cc, _) = client_config(&phone, pc.fingerprint(), Congestion::Floor).unwrap();
    let mut ct = session_transport_config(Congestion::Floor, false);
    ct.mtu_discovery_config(None);
    cc.transport_config(Arc::new(ct));
    let connecting = client.connect_with(cc, addr, SERVER_NAME).unwrap();
    let (tx, rx) = tokio::join!(connecting, async {
        server.accept().await.unwrap().await.unwrap()
    });
    (tx.unwrap(), rx, server, client)
}

#[tokio::test]
async fn base_max_datagram_is_quinns_limit_at_the_initial_mtu() {
    let (tx, rx, _s, _c) = connected_at_initial_mtu().await;
    for conn in [&tx, &rx] {
        assert_eq!(conn.stats().path.current_mtu, INITIAL_MTU);
        // Pins quinn's overhead: an upgrade that changes it fails here.
        assert_eq!(conn.max_datagram_size(), Some(BASE_MAX_DATAGRAM));
    }
}

#[tokio::test]
async fn a_full_video_fragment_fits_and_travels_at_the_initial_mtu() {
    const { assert!(VIDEO_FRAGMENT_HEADER_LEN + MAX_FRAGMENT_PAYLOAD <= BASE_MAX_DATAGRAM) };
    let (tx, rx, _s, _c) = connected_at_initial_mtu().await;
    let h = VideoFragmentHeader {
        stream_id: 1,
        frame_id: 7,
        frag_index: 0,
        frag_count: 2,
        fec_count: 1,
        capture_time_us: 123,
        flags: 0,
    };
    let payload = [0x5a; MAX_FRAGMENT_PAYLOAD];
    let mut out = vec![0u8; 2_000];
    let n = encode_video_fragment(&h, &payload, &mut out).unwrap();
    out.truncate(n);
    assert_eq!(n, VIDEO_FRAGMENT_HEADER_LEN + MAX_FRAGMENT_PAYLOAD);
    assert!(n <= tx.max_datagram_size().unwrap());
    tx.send_datagram(Bytes::from(out)).unwrap();
    let got = tokio::time::timeout(DEADLINE, rx.read_datagram())
        .await
        .unwrap()
        .unwrap();
    match decode(&got).unwrap() {
        GameDatagram::VideoFragment { header, payload: p } => {
            assert_eq!(header, h);
            assert_eq!(p, &payload[..]);
        }
        other => panic!("expected a VideoFragment, got {other:?}"),
    }
}
