use super::*;

use proptest::prelude::*;

/// Encodes with `enc` into a large buffer and returns the bytes.
fn bytes(enc: impl FnOnce(&mut [u8]) -> Result<usize, DatagramError>) -> Vec<u8> {
    let mut out = [0u8; 1600];
    let n = enc(&mut out).expect("encodes");
    out[..n].to_vec()
}

fn report() -> VideoReport {
    VideoReport {
        stream_id: 1,
        report_seq: 2,
        window_us: 50_000,
        highest_decoded_frame: Some(9),
        frames_delivered: 3,
        frames_lost: 1,
        fragments_expected: 40,
        fragments_received: 38,
        fragments_lost: 2,
        fragments_recovered: 2,
        arrival_jitter_us: 700,
        delay_min_us: 8_000,
        delay_max_us: 12_000,
        decode_time_max_us: 3_000,
    }
}

fn pad() -> GamepadState {
    GamepadState {
        seq: 1,
        time_us: 2,
        controller: 0,
        buttons: 0x1000,
        lx: -32768,
        ly: 32767,
        rx: 0,
        ry: -1,
        lt: 255,
        rt: 0,
    }
}

fn mouse() -> MouseState {
    MouseState {
        seq: 5,
        time_us: 6,
        buttons: 1,
        rel_x_total: -7,
        rel_y_total: 8,
        wheel_total: -120,
        abs_x: 32768,
        abs_y: 32768,
    }
}

/// One of each fixed-size kind, with its expected length.
fn fixed_samples() -> Vec<(Vec<u8>, usize)> {
    vec![
        (bytes(|o| encode_path_probe(1, 0, o)), PATH_PROBE_LEN),
        (bytes(|o| encode_path_echo(1, o)), PATH_PROBE_LEN),
        (
            bytes(|o| {
                encode_path_burst(
                    &PathBurst {
                        burst_id: 1,
                        index: 0,
                        count: 100,
                    },
                    0,
                    o,
                )
            }),
            PATH_BURST_LEN,
        ),
        (
            bytes(|o| {
                encode_path_burst_ack(
                    &PathBurstAck {
                        burst_id: 1,
                        received: 99,
                        bytes: 120_000,
                        span_us: 40_000,
                    },
                    o,
                )
            }),
            PATH_BURST_ACK_LEN,
        ),
        (
            bytes(|o| encode_video_report(&report(), o)),
            VIDEO_REPORT_LEN,
        ),
        (
            bytes(|o| encode_gamepad_state(&pad(), o)),
            GAMEPAD_STATE_LEN,
        ),
        (
            bytes(|o| {
                encode_gamepad_rumble(
                    &GamepadRumble {
                        seq: 1,
                        controller: 0,
                        large: 200,
                        small: 10,
                    },
                    o,
                )
            }),
            GAMEPAD_RUMBLE_LEN,
        ),
        (bytes(|o| encode_mouse_state(&mouse(), o)), MOUSE_STATE_LEN),
        (
            bytes(|o| encode_key_state(&KeyState::new(1, 2, &[]).unwrap(), o)),
            KEY_STATE_MIN_LEN,
        ),
    ]
}

#[test]
fn sizes_are_pinned() {
    for (b, len) in fixed_samples() {
        assert_eq!(b.len(), len, "{b:02x?}");
    }
    assert_eq!(VIDEO_REPORT_LEN, 50);
    assert_eq!(GAMEPAD_STATE_LEN, 27);
    assert_eq!(MOUSE_STATE_LEN, 31);
    let h = VideoFragmentHeader {
        stream_id: 0,
        frame_id: 0,
        frag_index: 0,
        frag_count: 1,
        fec_count: 0,
        capture_time_us: 0,
        flags: 0,
    };
    let full = bytes(|o| encode_video_fragment(&h, &[0; 1140], o));
    assert_eq!(full.len(), VIDEO_FRAGMENT_HEADER_LEN + 1140);
    assert_eq!(full.len(), 1162);
    assert_eq!(&full[..2], &[3, 0]);
}

#[test]
fn truncated_at_every_length() {
    let mut samples = fixed_samples();
    samples.push((
        bytes(|o| encode_key_state(&KeyState::new(1, 2, &[0x1e, 0xe048]).unwrap(), o)),
        KEY_STATE_MIN_LEN + 4,
    ));
    for (b, _) in samples {
        for len in 0..b.len() {
            assert_eq!(
                decode(&b[..len]),
                Err(DatagramError::Truncated),
                "{b:02x?} prefix {len}"
            );
        }
    }
}

#[test]
fn trailing_bytes_ignored() {
    for (b, _) in fixed_samples() {
        let expected = decode(&b).unwrap();
        let mut long = b.clone();
        long.extend_from_slice(&[0xAA; 30]);
        assert_eq!(decode(&long), Ok(expected));
    }
}

#[test]
fn key_count_17_is_error() {
    assert_eq!(
        KeyState::new(1, 2, &[0x1e; 17]),
        Err(DatagramError::TooManyKeys)
    );
    let mut b = bytes(|o| encode_key_state(&KeyState::new(1, 2, &[0x1e; 16]).unwrap(), o));
    b[14] = 17;
    b.extend_from_slice(&[0x1e, 0]);
    assert_eq!(decode(&b), Err(DatagramError::TooManyKeys));
}

#[test]
fn key_state_round_trips_in_order() {
    let k = KeyState::new(9, 10, &[0x1d, 0xe038, 0x1e]).unwrap();
    let b = bytes(|o| encode_key_state(&k, o));
    let Ok(GameDatagram::KeyState(back)) = decode(&b) else {
        panic!("not a key state");
    };
    assert_eq!(back.keys(), &[0x1d, 0xe038, 0x1e]);
    assert_eq!(back, k);
}

#[test]
fn video_fragment_without_payload_is_error() {
    let h = VideoFragmentHeader {
        stream_id: 0,
        frame_id: 1,
        frag_index: 0,
        frag_count: 1,
        fec_count: 0,
        capture_time_us: 0,
        flags: 3,
    };
    let mut out = [0u8; 64];
    assert_eq!(
        encode_video_fragment(&h, &[], &mut out),
        Err(DatagramError::EmptyPayload)
    );
    let b = bytes(|o| encode_video_fragment(&h, &[7], o));
    assert_eq!(
        decode(&b[..VIDEO_FRAGMENT_HEADER_LEN]),
        Err(DatagramError::EmptyPayload)
    );
}

#[test]
fn probe_padding_ignored_and_echo_is_10_bytes() {
    let probe = bytes(|o| encode_path_probe(0x1122_3344_5566_7788, 1100, o));
    assert_eq!(probe.len(), 1100);
    assert_eq!(
        decode(&probe),
        Ok(GameDatagram::PathProbe {
            nonce: 0x1122_3344_5566_7788
        })
    );
    let echo = bytes(|o| encode_path_echo(0x1122_3344_5566_7788, o));
    assert_eq!(echo.len(), PATH_PROBE_LEN);
    assert!(echo.len() <= probe.len());
}

#[test]
fn small_buffer_is_reported() {
    let mut out = [0u8; GAMEPAD_STATE_LEN - 1];
    assert_eq!(
        encode_gamepad_state(&pad(), &mut out),
        Err(DatagramError::BufferTooSmall)
    );
    let mut out = [0u8; 50];
    assert_eq!(
        encode_path_probe(1, 51, &mut out),
        Err(DatagramError::BufferTooSmall)
    );
}

#[test]
fn unused_kinds_are_still_unknown() {
    for (m, k) in [(0u8, 6u8), (3, 2), (4, 2), (5, 2), (6, 0)] {
        assert_eq!(
            decode(&[m, k, 0, 0, 0, 0]),
            Err(DatagramError::Unknown { module: m, kind: k })
        );
    }
}

#[test]
fn absent_highest_frame_round_trips() {
    let r = VideoReport {
        highest_decoded_frame: None,
        ..report()
    };
    let b = bytes(|o| encode_video_report(&r, o));
    assert_eq!(b[3], 0);
    assert_eq!(decode(&b), Ok(GameDatagram::VideoReport(r)));
}

proptest! {
    #[test]
    fn fixed_kinds_round_trip(
        a in any::<(u32, u64, u8, u16, i16, i16, i16, i16, u8, u8)>(),
        m in any::<(u32, u64, u8, i32, i32, i32, u16, u16)>(),
        nonce in any::<u64>(),
        pad_to in 0usize..1300,
        burst in any::<(u32, u16, u16, u16, u32, u32)>(),
        rumble in any::<(u32, u8, u8, u8)>(),
    ) {
        let g = GamepadState {
            seq: a.0, time_us: a.1, controller: a.2, buttons: a.3,
            lx: a.4, ly: a.5, rx: a.6, ry: a.7, lt: a.8, rt: a.9,
        };
        prop_assert!(same(|o| encode_gamepad_state(&g, o), GameDatagram::GamepadState(g)), "round trip");
        let ms = MouseState {
            seq: m.0, time_us: m.1, buttons: m.2, rel_x_total: m.3, rel_y_total: m.4,
            wheel_total: m.5, abs_x: m.6, abs_y: m.7,
        };
        prop_assert!(same(|o| encode_mouse_state(&ms, o), GameDatagram::MouseState(ms)), "round trip");
        prop_assert!(same(|o| encode_path_probe(nonce, pad_to, o), GameDatagram::PathProbe { nonce }), "round trip");
        prop_assert!(same(|o| encode_path_echo(nonce, o), GameDatagram::PathEcho { nonce }), "round trip");
        let b = PathBurst { burst_id: burst.0, index: burst.1, count: burst.2 };
        prop_assert!(same(|o| encode_path_burst(&b, pad_to, o), GameDatagram::PathBurst(b)), "round trip");
        let ack = PathBurstAck { burst_id: burst.0, received: burst.3, bytes: burst.4, span_us: burst.5 };
        prop_assert!(same(|o| encode_path_burst_ack(&ack, o), GameDatagram::PathBurstAck(ack)), "round trip");
        let r = GamepadRumble { seq: rumble.0, controller: rumble.1, large: rumble.2, small: rumble.3 };
        prop_assert!(same(|o| encode_gamepad_rumble(&r, o), GameDatagram::GamepadRumble(r)), "round trip");
    }

    #[test]
    fn video_round_trips(
        h in any::<(u8, u32, u16, u16, u16, u64, u8)>(),
        payload in proptest::collection::vec(any::<u8>(), 1..=1140),
        r in any::<(u8, u16, u32, Option<u32>, u16, u16, [u32; 8])>(),
    ) {
        let header = VideoFragmentHeader {
            stream_id: h.0, frame_id: h.1, frag_index: h.2, frag_count: h.3,
            fec_count: h.4, capture_time_us: h.5, flags: h.6,
        };
        let b = bytes(|o| encode_video_fragment(&header, &payload, o));
        prop_assert_eq!(decode(&b), Ok(GameDatagram::VideoFragment { header, payload: &payload }));
        let rep = VideoReport {
            stream_id: r.0, report_seq: r.1, window_us: r.2, highest_decoded_frame: r.3,
            frames_delivered: r.4, frames_lost: r.5,
            fragments_expected: r.6[0], fragments_received: r.6[1], fragments_lost: r.6[2],
            fragments_recovered: r.6[3], arrival_jitter_us: r.6[4], delay_min_us: r.6[5],
            delay_max_us: r.6[6], decode_time_max_us: r.6[7],
        };
        prop_assert!(same(|o| encode_video_report(&rep, o), GameDatagram::VideoReport(rep)), "round trip");
    }

    #[test]
    fn key_state_round_trip(
        seq in any::<u32>(),
        time in any::<u64>(),
        keys in proptest::collection::vec(any::<u16>(), 0..=MAX_KEYS),
    ) {
        let k = KeyState::new(seq, time, &keys).unwrap();
        let b = bytes(|o| encode_key_state(&k, o));
        prop_assert_eq!(b.len(), KEY_STATE_MIN_LEN + 2 * keys.len());
        prop_assert_eq!(decode(&b), Ok(GameDatagram::KeyState(k)));
    }

    #[test]
    fn random_game_datagrams_never_panic(
        module in prop_oneof![Just(0u8), Just(3), Just(4), Just(5)],
        kind in 0u8..8,
        body in proptest::collection::vec(any::<u8>(), 0..1300),
    ) {
        let mut d = vec![module, kind];
        d.extend_from_slice(&body);
        let _ = decode(&d);
    }
}

/// Whether what `enc` writes decodes to `expected`.
fn same(
    enc: impl FnOnce(&mut [u8]) -> Result<usize, DatagramError>,
    expected: GameDatagram<'_>,
) -> bool {
    let b = bytes(enc);
    decode(&b) == Ok(expected)
}

#[test]
fn phase2_kinds_are_unknown_here() {
    for (m, k) in [(0u8, 0u8), (0, 1), (1, 0), (1, 1)] {
        assert_eq!(
            decode(&[m, k, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Err(DatagramError::Unknown { module: m, kind: k })
        );
    }
    assert_eq!(decode(&[]), Err(DatagramError::Truncated));
    assert_eq!(decode(&[5]), Err(DatagramError::Truncated));
}

proptest! {
    /// The `game_datagram_decode` fuzz property, run on stable: whatever decodes re-encodes to the
    /// bytes it was read from.
    #[test]
    fn decoded_reencodes_to_its_bytes(
        module in prop_oneof![Just(0u8), Just(3), Just(4), Just(5)],
        kind in 0u8..6,
        body in proptest::collection::vec(any::<u8>(), 0..80),
    ) {
        let mut data = vec![module, kind];
        data.extend_from_slice(&body);
        let Ok(dg) = decode(&data) else {
            return Ok(());
        };
        let mut out = [0u8; 256];
        let n = match dg {
            GameDatagram::PathProbe { nonce } => encode_path_probe(nonce, 0, &mut out),
            GameDatagram::PathEcho { nonce } => encode_path_echo(nonce, &mut out),
            GameDatagram::PathBurst(b) => encode_path_burst(&b, 0, &mut out),
            GameDatagram::PathBurstAck(a) => encode_path_burst_ack(&a, &mut out),
            GameDatagram::VideoFragment { header, payload } => {
                encode_video_fragment(&header, payload, &mut out)
            }
            GameDatagram::VideoReport(r) => encode_video_report(&r, &mut out),
            GameDatagram::GamepadState(g) => encode_gamepad_state(&g, &mut out),
            GameDatagram::GamepadRumble(g) => encode_gamepad_rumble(&g, &mut out),
            GameDatagram::KeyState(k) => encode_key_state(&k, &mut out),
            GameDatagram::MouseState(m) => encode_mouse_state(&m, &mut out),
        }
        .unwrap();
        let mut want = data[..n].to_vec();
        if let GameDatagram::VideoReport(_) = dg {
            want[3] &= 1;
            if want[3] == 0 {
                want[10..14].fill(0);
            }
        }
        if let GameDatagram::PathBurst(_) = dg {
            // Padding is written as zeros.
            want[10..].fill(0);
        }
        prop_assert_eq!(&out[..n], &want[..]);
    }
}

#[test]
fn burst_shorter_than_its_ack_is_truncated() {
    let mut out = [0u8; 64];
    let b = PathBurst {
        burst_id: 1,
        index: 0,
        count: 1,
    };
    let n = encode_path_burst(&b, 0, &mut out).unwrap();
    assert_eq!(n, PATH_BURST_ACK_LEN);
    assert_eq!(decode(&out[..n]), Ok(GameDatagram::PathBurst(b)));
    assert_eq!(decode(&out[..n - 1]), Err(DatagramError::Truncated));
}

#[test]
fn debug_hides_keys_and_screen_content() {
    let k = KeyState::new(1, 2, &[0x1e, 0x30]).unwrap();
    let text = format!("{:?}", GameDatagram::KeyState(k));
    assert!(text.contains("held: 2"), "{text}");
    assert!(!text.contains("30") && !text.contains("48"), "{text}");
    let mut out = [0u8; 64];
    let header = VideoFragmentHeader {
        stream_id: 0,
        frame_id: 0,
        frag_index: 0,
        frag_count: 1,
        fec_count: 0,
        capture_time_us: 0,
        flags: 0,
    };
    let n = encode_video_fragment(&header, &[0xab; 5], &mut out).unwrap();
    let text = format!("{:?}", decode(&out[..n]).unwrap());
    assert!(
        text.contains("payload_len: 5") && !text.contains("171"),
        "{text}"
    );
}
