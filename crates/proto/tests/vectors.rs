//! Byte vectors kept across versions (§4.5): every vector must decode with today's code and
//! re-encode to the very same bytes.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use pcphonic_proto::control::{self, Decoded};
use pcphonic_proto::datagram::{self, Datagram};
use pcphonic_proto::game_datagram::{self as gd, GameDatagram};
use pcphonic_proto::pairing::{PAIRING_BASE, PairingInfo};
use pcphonic_proto::probe;
use pcphonic_proto::wire::pcm_samples;

const PHASE2: &str = include_str!("vectors/phase2.txt");

fn hex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "odd hex length");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex digit"))
        .collect()
}

/// A minor-4 datagram: the phase-2 decoder must call it unknown, the game decoder must take it.
fn reencode_game(name: &str, bytes: &[u8]) -> Vec<u8> {
    assert!(
        matches!(
            datagram::decode(bytes),
            Err(datagram::DatagramError::Unknown { .. })
        ),
        "{name}: the phase-2 decoder must report it as unknown"
    );
    let mut out = [0u8; 1500];
    let n = match gd::decode(bytes).expect("game datagram vector decodes") {
        GameDatagram::PathProbe { nonce } => gd::encode_path_probe(nonce, 0, &mut out),
        GameDatagram::PathEcho { nonce } => gd::encode_path_echo(nonce, &mut out),
        GameDatagram::PathBurst(b) => gd::encode_path_burst(&b, 0, &mut out),
        GameDatagram::PathBurstAck(a) => gd::encode_path_burst_ack(&a, &mut out),
        GameDatagram::VideoFragment { header, payload } => {
            gd::encode_video_fragment(&header, payload, &mut out)
        }
        GameDatagram::VideoReport(r) => gd::encode_video_report(&r, &mut out),
        GameDatagram::GamepadState(g) => gd::encode_gamepad_state(&g, &mut out),
        GameDatagram::GamepadRumble(g) => gd::encode_gamepad_rumble(&g, &mut out),
        GameDatagram::KeyState(k) => gd::encode_key_state(&k, &mut out),
        GameDatagram::MouseState(m) => gd::encode_mouse_state(&m, &mut out),
    }
    .expect("game datagram vector re-encodes");
    out[..n].to_vec()
}

fn reencode(name: &str, bytes: &[u8]) -> Vec<u8> {
    if name.starts_with("qr_") {
        let uri = format!("{PAIRING_BASE}{}", URL_SAFE_NO_PAD.encode(bytes));
        let info = PairingInfo::parse(&uri).expect("QR vector parses");
        let again = info.to_uri().expect("QR vector re-encodes");
        URL_SAFE_NO_PAD
            .decode(again.strip_prefix(PAIRING_BASE).expect("our prefix"))
            .expect("base64")
    } else if name.starts_with("ctl_") {
        let (decoded, used) = control::decode_frame(bytes)
            .expect("control vector decodes")
            .expect("complete frame");
        assert_eq!(used, bytes.len(), "{name}: whole frame consumed");
        let Decoded::Msg(msg) = decoded else {
            panic!("{name}: unknown message type");
        };
        let mut out = Vec::new();
        control::encode_frame(&msg, &mut out).expect("control vector re-encodes");
        out
    } else if name.starts_with("dg_") {
        let mut out = [0u8; 1500];
        let Ok(dg) = datagram::decode(bytes) else {
            return reencode_game(name, bytes);
        };
        let n = match dg {
            Datagram::ClockPing { id, t0 } => datagram::encode_clock_ping(id, t0, &mut out),
            Datagram::ClockPong { id, t0, t1, t2 } => {
                datagram::encode_clock_pong(id, t0, t1, t2, &mut out)
            }
            Datagram::MicFrame { header, payload } => {
                let pcm: Vec<i16> = pcm_samples(payload).collect();
                datagram::encode_mic(&header, &pcm, &mut out)
            }
            Datagram::MicEvent(e) => datagram::encode_mic_event(&e, &mut out),
        }
        .expect("datagram vector re-encodes");
        out[..n].to_vec()
    } else if name.starts_with("probe_") {
        let d = probe::decode_discovery(bytes).expect("probe vector decodes");
        let mut out = [0u8; 64];
        let n = probe::encode_discovery(&d, &mut out).expect("probe vector re-encodes");
        out[..n].to_vec()
    } else {
        panic!("{name}: unknown vector prefix");
    }
}

#[test]
fn vectors_decode_and_reencode() {
    let mut count = 0;
    for line in PHASE2.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, hex_str) = line.split_once(' ').expect("`name hex` line");
        let bytes = hex(hex_str);
        assert_eq!(reencode(name, &bytes), bytes, "{name}");
        count += 1;
    }
    // One vector per QR payload, control message, datagram kind and probe kind.
    assert_eq!(count, 34);
}

/// The minor-1 MicEvent vector, checked field by field (not only re-encoded).
#[test]
fn mic_event_vector() {
    let line = PHASE2
        .lines()
        .find(|l| l.starts_with("dg_mic_event "))
        .expect("dg_mic_event vector");
    let (_, hex_str) = line.split_once(' ').expect("`name hex` line");
    let bytes = hex(hex_str.trim());
    assert_eq!(
        datagram::decode(&bytes),
        Ok(Datagram::MicEvent(datagram::MicEvent {
            event_seq: 5,
            capture_time_us: 1_000_000,
            kind: datagram::event_kind::PROXIMITY,
            value: 1,
        }))
    );
}
