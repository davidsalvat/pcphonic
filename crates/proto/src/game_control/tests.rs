use super::*;
use crate::control::{ControlMsg, Decoded, MAX_BODY, decode_frame, encode_frame};
use proptest::prelude::*;
use std::net::{Ipv4Addr, Ipv6Addr};

fn frame(msg: &GameMsg) -> Vec<u8> {
    let mut out = Vec::new();
    encode_frame(&ControlMsg::Game(msg.clone()), &mut out).expect("encodes");
    out
}

/// A raw frame from a type and a TLV body.
fn raw(msg_type: u8, body: &[u8]) -> Vec<u8> {
    let mut out = (body.len() as u16).to_le_bytes().to_vec();
    out.push(msg_type);
    out.extend_from_slice(body);
    out
}

fn decoded(buf: &[u8]) -> Result<Decoded, ControlError> {
    let (d, used) = decode_frame(buf)?.expect("complete frame");
    assert_eq!(used, buf.len());
    Ok(d)
}

fn game(buf: &[u8]) -> Result<GameMsg, ControlError> {
    match decoded(buf)? {
        Decoded::Msg(ControlMsg::Game(g)) => Ok(g),
        other => panic!("not a game message: {other:?}"),
    }
}

fn proof() -> ProofRef {
    ProofRef {
        challenge_id: 7,
        signature: Signature(vec![0x30; 70]),
    }
}

// ------------------------------------------------------------------ strategies

fn short_string(max: usize) -> impl Strategy<Value = String> {
    proptest::string::string_regex(&format!("[ -~]{{0,{max}}}|.{{0,{}}}", max / 4)).unwrap()
}

fn name() -> impl Strategy<Value = DisplayName> {
    short_string(MAX_NAME).prop_map(DisplayName)
}

fn key() -> impl Strategy<Value = DeviceKey> {
    any::<[u8; 32]>().prop_map(DeviceKey)
}

fn sig() -> impl Strategy<Value = Signature> {
    proptest::collection::vec(any::<u8>(), MIN_SIGNATURE_LEN..=MAX_SIGNATURE_LEN)
        .prop_map(Signature)
}

fn proof_ref() -> impl Strategy<Value = ProofRef> {
    (any::<u64>(), sig()).prop_map(|(challenge_id, signature)| ProofRef {
        challenge_id,
        signature,
    })
}

fn path() -> impl Strategy<Value = WirePath> {
    prop_oneof![
        Just(WirePath::UsbCable),
        Just(WirePath::SameLan),
        Just(WirePath::PcHotspot),
        Just(WirePath::WifiDirect),
        Just(WirePath::InternetRelay),
        key().prop_map(WirePath::ViaDevice),
        (6u8..=255).prop_map(WirePath::Other),
    ]
}

fn known_path() -> impl Strategy<Value = WirePath> {
    path().prop_filter("known kind", |p| !matches!(p, WirePath::Other(_)))
}

fn ip() -> impl Strategy<Value = IpAddr> {
    prop_oneof![
        any::<[u8; 4]>().prop_map(|b| IpAddr::V4(Ipv4Addr::from(b))),
        any::<[u8; 16]>().prop_map(|b| IpAddr::V6(Ipv6Addr::from(b))),
    ]
}

fn entry() -> impl Strategy<Value = PathEntry> {
    (
        known_path(),
        any::<(u16, u16, u16)>(),
        any::<(Option<u32>, Option<u32>, Option<u32>)>(),
    )
        .prop_map(
            |(path, (replies, lost, loss_permille), (p95, jitter, kbps))| PathEntry {
                path,
                replies,
                lost,
                loss_permille,
                p95_rtt_us: p95,
                jitter_us: jitter,
                throughput_kbps: kbps,
            },
        )
}

fn session_msg() -> BoxedStrategy<GameMsg> {
    prop_oneof![
        any::<u8>().prop_map(|r| GameMsg::DeviceRole(Role::from_wire(r))),
        proptest::collection::vec(
            (any::<u32>(), name()).prop_map(|(app_id, name)| AppEntry { app_id, name }),
            0..=MAX_APPS
        )
        .prop_map(GameMsg::AppList),
        (
            any::<u32>(),
            proptest::collection::vec(any::<u8>(), 0..=MAX_ICON_BYTES)
        )
            .prop_map(|(app_id, png)| GameMsg::AppIcon {
                app_id,
                png: Png(png)
            }),
        (any::<u32>(), any::<u8>(), proptest::option::of(key())).prop_map(
            |(app_id, want_input, screen)| GameMsg::PlayRequest {
                app_id,
                want_input,
                screen
            }
        ),
        (any::<u32>(), any::<u8>(), any::<u8>()).prop_map(|(app_id, granted, r)| {
            GameMsg::PlayResult {
                app_id,
                granted,
                reason: PlayReason::from_wire(r),
            }
        }),
        (any::<u32>(), any::<u8>()).prop_map(|(app_id, s)| GameMsg::PlayState {
            app_id,
            state: PlayStatus::from_wire(s)
        }),
        any::<u32>().prop_map(|app_id| GameMsg::PlayStop { app_id }),
        (any::<u8>(), proptest::option::of(any::<u8>())).prop_map(|(granted, r)| {
            GameMsg::InputGrant {
                granted,
                reason: r.map(GrantReason::from_wire),
            }
        }),
    ]
    .boxed()
}

fn admin_msg() -> BoxedStrategy<GameMsg> {
    prop_oneof![
        (any::<u64>(), any::<u8>(), any::<[u8; 32]>()).prop_map(|(challenge_id, p, n)| {
            GameMsg::ProofChallenge {
                challenge_id,
                purpose: ProofPurpose::from_wire(p),
                nonce: Nonce(n),
            }
        }),
        proof_ref().prop_map(GameMsg::ProofResponse),
        Just(GameMsg::AdminChallengeRequest),
        (
            proof_ref(),
            key(),
            any::<[u8; 16]>(),
            any::<u8>(),
            proptest::option::of(name()),
            any::<u16>(),
            proptest::collection::vec(ip(), 0..=MAX_ADDRESSES),
        )
            .prop_map(|(proof, key, token, role, name, port, addrs)| {
                GameMsg::TvIntroduce(TvIntroduce {
                    proof,
                    key,
                    token: Token(token),
                    role: Role::from_wire(role),
                    name,
                    port,
                    addrs: Addrs(addrs),
                })
            }),
        (
            proof_ref(),
            key(),
            any::<u32>(),
            proptest::option::of(any::<u8>()),
            proptest::option::of(any::<(u8, u8)>()),
        )
            .prop_map(|(proof, device, app_id, view, input)| {
                GameMsg::AdminSetPolicy(AdminPolicy {
                    proof,
                    device,
                    app_id,
                    view: view.map(ViewPolicy::from_wire),
                    input: input.map(|(k, p)| (k, InputPolicy::from_wire(p))),
                })
            }),
        (proof_ref(), key()).prop_map(|(proof, device)| GameMsg::AdminForget { proof, device }),
        (any::<u8>(), any::<u8>()).prop_map(|(a, c)| GameMsg::AdminResult {
            action: AdminAction::from_wire(a),
            code: AdminCode::from_wire(c)
        }),
        (
            key(),
            any::<u8>(),
            proptest::option::of(name()),
            proptest::option::of((
                any::<u16>(),
                proptest::collection::vec(ip(), 0..=MAX_ADDRESSES)
            ))
        )
            .prop_map(|(key, r, name, reach)| GameMsg::HomeAdd {
                key,
                role: Role::from_wire(r),
                name,
                reach: reach.map(|(port, addrs)| Reach {
                    port,
                    addrs: Addrs(addrs),
                }),
            }),
        key().prop_map(|key| GameMsg::HomeForget { key }),
        key().prop_map(|key| GameMsg::HomeForgetAck { key }),
    ]
    .boxed()
}

fn media_msg() -> BoxedStrategy<GameMsg> {
    let decoder = (
        any::<u8>(),
        any::<u16>(),
        any::<u16>(),
        any::<u8>(),
        any::<bool>(),
    )
        .prop_map(
            |(c, max_width, max_height, max_fps, low_latency)| DecoderLimits {
                codec: VideoCodec::from_wire(c),
                max_width,
                max_height,
                max_fps,
                low_latency,
            },
        );
    prop_oneof![
        (
            proptest::collection::vec(decoder, 0..=MAX_DECODERS),
            proptest::option::of(any::<(u16, u16)>())
        )
            .prop_map(|(decoders, screen)| GameMsg::VideoOffer { decoders, screen }),
        (
            any::<(u8, u8, u16, u16, u8)>(),
            proptest::collection::vec(any::<u8>(), 0..=MAX_CODEC_CONFIG)
        )
            .prop_map(|((stream_id, c, width, height, fps), codec_config)| {
                GameMsg::VideoConfig(VideoConfig {
                    stream_id,
                    codec: VideoCodec::from_wire(c),
                    width,
                    height,
                    fps,
                    codec_config,
                })
            }),
        any::<u8>().prop_map(|stream_id| GameMsg::KeyframeRequest { stream_id }),
        (any::<u32>(), any::<u8>(), key(), key()).prop_map(|(flow_id, k, source, sink)| {
            GameMsg::FlowOpen {
                flow_id,
                kind: FlowKind::from_wire(k),
                source,
                sink,
            }
        }),
        (any::<u32>(), any::<u8>()).prop_map(|(flow_id, r)| GameMsg::FlowClose {
            flow_id,
            reason: FlowCloseReason::from_wire(r)
        }),
        (
            any::<u32>(),
            any::<u8>(),
            proptest::option::of(path()),
            proptest::option::of(any::<u8>())
        )
            .prop_map(|(flow_id, op, path, r)| GameMsg::PathSwitch {
                flow_id,
                op: PathOp::from_wire(op),
                path,
                reason: r.map(SwitchReason::from_wire),
            }),
        (any::<u32>(), path()).prop_map(|(flow_id, path)| GameMsg::PathArrived { flow_id, path }),
        (
            key(),
            proptest::collection::vec(entry(), 0..=MAX_REPORT_PATHS)
        )
            .prop_map(|(peer, paths)| GameMsg::PathReport { peer, paths }),
        (key(), path(), any::<u8>()).prop_map(|(peer, path, k)| GameMsg::PathMeasure {
            peer,
            path,
            kind: MeasureKind::from_wire(k),
        }),
    ]
    .boxed()
}

fn any_game() -> impl Strategy<Value = GameMsg> {
    prop_oneof![session_msg(), admin_msg(), media_msg()]
}

proptest! {
    #[test]
    fn every_game_message_round_trips(msg in any_game()) {
        let f = frame(&msg);
        prop_assert!(f.len() <= MAX_BODY + 3);
        prop_assert_eq!(f[2], msg.msg_type());
        prop_assert_eq!(game(&f), Ok(msg));
    }

    #[test]
    fn random_game_bodies_never_panic(
        t in FIRST_TYPE..=LAST_TYPE,
        body in proptest::collection::vec(any::<u8>(), 0..600),
    ) {
        let _ = decode_frame(&raw(t, &body));
    }
}

// ------------------------------------------------------------------ fixed cases

#[test]
fn types_are_16_to_42_and_43_is_unknown() {
    assert!(!is_game_type(15));
    assert!(is_game_type(16));
    assert!(is_game_type(42));
    assert!(!is_game_type(43));
    assert_eq!(
        decoded(&raw(43, &[1, 1, 0])),
        Ok(Decoded::Unknown { msg_type: 43 })
    );
    // Types 8–15 stay free for the other planned minors.
    for t in 8..16 {
        assert_eq!(decoded(&raw(t, &[])), Ok(Decoded::Unknown { msg_type: t }));
    }
}

#[test]
fn hand_written_play_request_decodes() {
    // PlayRequest { app 3, gamepad + touch, no screen }, with an unknown tag 9 to skip.
    let body = [1, 4, 3, 0, 0, 0, 2, 1, 0b011, 9, 2, 0xaa, 0xbb];
    assert_eq!(
        game(&raw(19, &body)),
        Ok(GameMsg::PlayRequest {
            app_id: 3,
            want_input: 0b011,
            screen: None
        })
    );
}

#[test]
fn icon_over_3825_bytes_is_rejected() {
    assert_eq!(MAX_ICON_BYTES, 3825);
    let big = GameMsg::AppIcon {
        app_id: 1,
        png: Png(vec![0; MAX_ICON_BYTES + 1]),
    };
    let mut out = Vec::new();
    assert_eq!(
        encode_frame(&ControlMsg::Game(big), &mut out),
        Err(ControlError::BadField {
            msg_type: 18,
            tag: 2
        })
    );
    assert!(out.is_empty());
    // 15 full chunks of 255, then one more byte.
    let mut body = vec![1, 4, 1, 0, 0, 0];
    for _ in 0..15 {
        body.push(2);
        body.push(255);
        body.extend_from_slice(&[0u8; 255]);
    }
    body.extend_from_slice(&[2, 1, 0]);
    assert_eq!(
        game(&raw(18, &body)),
        Err(ControlError::BadField {
            msg_type: 18,
            tag: 2
        })
    );
}

#[test]
fn apps_beyond_32_are_dropped() {
    let mut body = Vec::new();
    for i in 0..40u32 {
        body.extend_from_slice(&[1, 6]);
        body.extend_from_slice(&i.to_le_bytes());
        body.extend_from_slice(&[1, b'g']);
    }
    let Ok(GameMsg::AppList(apps)) = game(&raw(17, &body)) else {
        panic!("not an app list");
    };
    assert_eq!(apps.len(), MAX_APPS);
    assert_eq!(apps[31].app_id, 31);
    let too_many = GameMsg::AppList(vec![
        AppEntry {
            app_id: 0,
            name: DisplayName("g".into())
        };
        MAX_APPS + 1
    ]);
    assert!(encode_frame(&ControlMsg::Game(too_many), &mut Vec::new()).is_err());
}

#[test]
fn app_entry_shorter_than_its_id_is_malformed() {
    assert_eq!(
        game(&raw(17, &[1, 3, 0, 0, 0])),
        Err(ControlError::BadField {
            msg_type: 17,
            tag: 1
        })
    );
}

#[test]
fn signature_length_bounds() {
    for len in [MIN_SIGNATURE_LEN - 1, MAX_SIGNATURE_LEN + 1] {
        let mut body = vec![1, 8, 7, 0, 0, 0, 0, 0, 0, 0, 2, len as u8];
        body.extend(std::iter::repeat_n(0x30, len));
        assert_eq!(
            game(&raw(25, &body)),
            Err(ControlError::BadField {
                msg_type: 25,
                tag: 2
            }),
            "len {len}"
        );
        let msg = GameMsg::ProofResponse(ProofRef {
            challenge_id: 7,
            signature: Signature(vec![0x30; len]),
        });
        assert!(encode_frame(&ControlMsg::Game(msg), &mut Vec::new()).is_err());
    }
}

#[test]
fn proof_response_needs_both_fields() {
    assert_eq!(
        game(&raw(25, &[1, 8, 7, 0, 0, 0, 0, 0, 0, 0])),
        Err(ControlError::MissingField {
            msg_type: 25,
            tag: 2
        })
    );
}

#[test]
fn unknown_reason_and_state_decode_as_other() {
    assert_eq!(
        game(&raw(20, &[1, 4, 1, 0, 0, 0, 2, 1, 0, 3, 1, 200])),
        Ok(GameMsg::PlayResult {
            app_id: 1,
            granted: 0,
            reason: PlayReason::Other(200)
        })
    );
    assert_eq!(
        game(&raw(21, &[1, 4, 1, 0, 0, 0, 2, 1, 9])),
        Ok(GameMsg::PlayState {
            app_id: 1,
            state: PlayStatus::Other(9)
        })
    );
}

#[test]
fn every_ws1_refusal_has_a_reason() {
    let reasons = [
        PlayReason::AskedAndDenied,
        PlayReason::Timeout,
        PlayReason::NotAdmin,
        PlayReason::Busy,
        PlayReason::NotAPhone,
        PlayReason::UnknownScreen,
        PlayReason::ViewNotAllowed,
        PlayReason::LockedOut,
    ];
    for r in reasons {
        assert!(!matches!(
            PlayReason::from_wire(r.to_wire()),
            PlayReason::Other(_)
        ));
    }
    assert_eq!(ProofPurpose::StartSession.to_wire(), 1);
    assert_eq!(ProofPurpose::Reauth.to_wire(), 2);
    assert_eq!(ProofPurpose::AdminAction.to_wire(), 3);
}

#[test]
fn via_device_needs_a_32_byte_key() {
    let mut body = vec![1, 4, 1, 0, 0, 0, 2, 32, 5];
    body.extend_from_slice(&[0xab; 31]);
    assert_eq!(
        game(&raw(40, &body)),
        Err(ControlError::BadField {
            msg_type: 40,
            tag: 2
        })
    );
    assert_eq!(
        game(&raw(40, &[1, 4, 1, 0, 0, 0, 2, 0])),
        Err(ControlError::BadField {
            msg_type: 40,
            tag: 2
        })
    );
}

#[test]
fn unknown_path_kind_in_switch_is_other() {
    // Kind 9 with 3 extra bytes from a newer version.
    assert_eq!(
        game(&raw(39, &[1, 4, 2, 0, 0, 0, 2, 1, 0, 3, 4, 9, 1, 2, 3])),
        Ok(GameMsg::PathSwitch {
            flow_id: 2,
            op: PathOp::Carry,
            path: Some(WirePath::Other(9)),
            reason: None,
        })
    );
    // Other(0..=5) cannot be encoded: it would read back as a known kind.
    let msg = GameMsg::PathArrived {
        flow_id: 1,
        path: WirePath::Other(1),
    };
    assert!(encode_frame(&ControlMsg::Game(msg), &mut Vec::new()).is_err());
}

#[test]
fn unknown_path_kind_in_report_is_skipped() {
    let mut body = vec![1, 32];
    body.extend_from_slice(&[0x11; 32]);
    let mut stats = [0u8; STATS_LEN];
    stats[0] = STAT_P95;
    stats[1] = 10;
    stats[7] = 100;
    // Unknown kind 7 (with 2 bytes of its own), then same LAN.
    for path in [&[7u8, 0xaa, 0xbb][..], &[1]] {
        body.push(2);
        body.push((1 + path.len() + STATS_LEN) as u8);
        body.push(path.len() as u8);
        body.extend_from_slice(path);
        body.extend_from_slice(&stats);
    }
    assert_eq!(
        game(&raw(41, &body)),
        Ok(GameMsg::PathReport {
            peer: DeviceKey([0x11; 32]),
            paths: vec![PathEntry {
                path: WirePath::SameLan,
                replies: 10,
                lost: 0,
                loss_permille: 0,
                p95_rtt_us: Some(100),
                jitter_us: None,
                throughput_kbps: None,
            }],
        })
    );
}

#[test]
fn report_entry_shorter_than_its_stats_is_malformed() {
    let mut body = vec![1, 32];
    body.extend_from_slice(&[0; 32]);
    // Path [1], then only 3 of the 19 stats bytes.
    body.extend_from_slice(&[2, 5, 1, 1, 0, 1, 0]);
    assert_eq!(
        game(&raw(41, &body)),
        Err(ControlError::BadField {
            msg_type: 41,
            tag: 2
        })
    );
}

#[test]
fn entries_and_paths_may_grow() {
    // A newer version appends bytes to a path value, a report entry and an app entry.
    let mut body = vec![1, 32];
    body.extend_from_slice(&[0x11; 32]);
    let mut entry = vec![3, 1, 0xee, 0xee];
    let mut stats = [0u8; STATS_LEN];
    stats[1] = 4;
    entry.extend_from_slice(&stats);
    entry.extend_from_slice(&[0xdd; 5]);
    body.push(2);
    body.push(entry.len() as u8);
    body.extend_from_slice(&entry);
    let Ok(GameMsg::PathReport { paths, .. }) = game(&raw(41, &body)) else {
        panic!("not a report");
    };
    assert_eq!(paths.len(), 1);
    assert_eq!((paths[0].path, paths[0].replies), (WirePath::SameLan, 4));

    assert_eq!(
        game(&raw(40, &[1, 4, 9, 0, 0, 0, 2, 3, 0, 1, 2])),
        Ok(GameMsg::PathArrived {
            flow_id: 9,
            path: WirePath::UsbCable
        })
    );

    let body = [1, 9, 7, 0, 0, 0, 2, b'a', b'b', 0xff, 0xff];
    assert_eq!(
        game(&raw(17, &body)),
        Ok(GameMsg::AppList(vec![AppEntry {
            app_id: 7,
            name: DisplayName("ab".into())
        }]))
    );
}

#[test]
fn app_entry_name_longer_than_its_value_is_malformed() {
    assert_eq!(
        game(&raw(17, &[1, 6, 7, 0, 0, 0, 5, b'a'])),
        Err(ControlError::BadField {
            msg_type: 17,
            tag: 1
        })
    );
}

#[test]
fn path_measure_decodes() {
    let mut body = vec![1, 32];
    body.extend_from_slice(&[0x22; 32]);
    body.extend_from_slice(&[2, 1, 3, 3, 1, 1]);
    assert_eq!(
        game(&raw(42, &body)),
        Ok(GameMsg::PathMeasure {
            peer: DeviceKey([0x22; 32]),
            path: WirePath::WifiDirect,
            kind: MeasureKind::Burst,
        })
    );
}

#[test]
fn home_add_addresses_without_a_port_are_dropped() {
    let mut body = vec![1, 32];
    body.extend_from_slice(&[0x33; 32]);
    body.extend_from_slice(&[2, 1, 1, 5, 5, 4, 192, 168, 1, 9]);
    assert_eq!(
        game(&raw(31, &body)),
        Ok(GameMsg::HomeAdd {
            key: DeviceKey([0x33; 32]),
            role: Role::Screen,
            name: None,
            reach: None,
        })
    );
}

#[test]
fn reports_and_offers_beyond_8_are_dropped() {
    let mut body = Vec::new();
    for i in 0..12u8 {
        body.extend_from_slice(&[1, 7, 0, i, 0, 0, 0, 60, 1]);
    }
    let Ok(GameMsg::VideoOffer { decoders, screen }) = game(&raw(34, &body)) else {
        panic!("not an offer");
    };
    assert_eq!(decoders.len(), MAX_DECODERS);
    assert_eq!(screen, None);
    assert!(decoders.iter().all(|d| d.low_latency && d.max_fps == 60));
}

#[test]
fn longer_decoder_entry_is_accepted() {
    // A newer version appends a byte to each decoder entry.
    let body = [1, 8, 1, 0x80, 0x07, 0x38, 0x04, 60, 1, 0xff];
    assert_eq!(
        game(&raw(34, &body)),
        Ok(GameMsg::VideoOffer {
            decoders: vec![DecoderLimits {
                codec: VideoCodec::Hevc,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                low_latency: true,
            }],
            screen: None,
        })
    );
}

#[test]
fn codec_config_over_1020_is_rejected() {
    assert_eq!(MAX_CODEC_CONFIG, 1020);
    let msg = GameMsg::VideoConfig(VideoConfig {
        stream_id: 0,
        codec: VideoCodec::H264,
        width: 1920,
        height: 1080,
        fps: 60,
        codec_config: vec![0; MAX_CODEC_CONFIG + 1],
    });
    assert!(encode_frame(&ControlMsg::Game(msg), &mut Vec::new()).is_err());
    let mut body = vec![1, 1, 0, 2, 1, 0, 3, 2, 0x80, 7, 4, 2, 0x38, 4, 5, 1, 60];
    for _ in 0..5 {
        body.push(6);
        body.push(255);
        body.extend_from_slice(&[0; 255]);
    }
    assert_eq!(
        game(&raw(35, &body)),
        Err(ControlError::BadField {
            msg_type: 35,
            tag: 6
        })
    );
}

#[test]
fn admin_challenge_request_has_no_fields() {
    let f = frame(&GameMsg::AdminChallengeRequest);
    assert_eq!(f, vec![0, 0, 26]);
    assert_eq!(game(&f), Ok(GameMsg::AdminChallengeRequest));
    // A truncated unknown tag is still malformed.
    assert!(game(&raw(26, &[9, 3, 0])).is_err());
}

#[test]
fn debug_hides_secrets() {
    let msgs = [
        GameMsg::AppList(vec![AppEntry {
            app_id: 1,
            name: DisplayName("Halo Infinite".into()),
        }]),
        GameMsg::AppIcon {
            app_id: 1,
            png: Png(vec![0xee; 40]),
        },
        GameMsg::ProofChallenge {
            challenge_id: 1,
            purpose: ProofPurpose::StartSession,
            nonce: Nonce([0xee; 32]),
        },
        GameMsg::ProofResponse(ProofRef {
            challenge_id: 1,
            signature: Signature(vec![0xee; 70]),
        }),
        GameMsg::TvIntroduce(TvIntroduce {
            proof: proof(),
            key: DeviceKey([0xee; 32]),
            token: Token([0xee; 16]),
            role: Role::Screen,
            name: Some(DisplayName("Tele del salon".into())),
            port: 47801,
            addrs: Addrs(vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))]),
        }),
        GameMsg::HomeAdd {
            key: DeviceKey([0xee; 32]),
            role: Role::Phone,
            name: Some(DisplayName("Pixel de Ana".into())),
            reach: Some(Reach {
                port: 47801,
                addrs: Addrs(vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 21))]),
            }),
        },
        GameMsg::PathReport {
            peer: DeviceKey([0xee; 32]),
            paths: vec![],
        },
    ];
    for msg in msgs {
        let text = format!("{:?}", ControlMsg::Game(msg));
        for secret in ["Halo", "Tele", "Ana", "238", "192", "47801"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    }
}
