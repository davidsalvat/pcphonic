//! Any game streaming datagram from a peer (minor ≥ 4): decoding never panics, and every decoded
//! datagram re-encodes to the bytes it was read from (trailing bytes and padding are ignored by
//! the decoder, so only the encoded length is compared).
#![no_main]

use libfuzzer_sys::fuzz_target;
use pcphonic_proto::game_datagram::{self as gd, GameDatagram};

fuzz_target!(|data: &[u8]| {
    let Ok(dg) = gd::decode(data) else {
        return;
    };
    let mut out = [0u8; 2048];
    let n = match dg {
        GameDatagram::PathProbe { nonce } => gd::encode_path_probe(nonce, 0, &mut out),
        GameDatagram::PathEcho { nonce } => gd::encode_path_echo(nonce, &mut out),
        GameDatagram::PathBurst(b) => gd::encode_path_burst(&b, 0, &mut out),
        GameDatagram::PathBurstAck(a) => gd::encode_path_burst_ack(&a, &mut out),
        GameDatagram::VideoFragment { header, payload } => {
            if data.len() > out.len() {
                return;
            }
            gd::encode_video_fragment(&header, payload, &mut out)
        }
        GameDatagram::VideoReport(r) => gd::encode_video_report(&r, &mut out),
        GameDatagram::GamepadState(g) => gd::encode_gamepad_state(&g, &mut out),
        GameDatagram::GamepadRumble(g) => gd::encode_gamepad_rumble(&g, &mut out),
        GameDatagram::KeyState(k) => gd::encode_key_state(&k, &mut out),
        GameDatagram::MouseState(m) => gd::encode_mouse_state(&m, &mut out),
    }
    .expect("a decoded game datagram re-encodes");
    // A VideoReport keeps only bit 0 of its flags, and writes 0 for an absent highest frame.
    if let GameDatagram::VideoReport(_) = dg {
        let mut want = data[..n].to_vec();
        want[3] &= 1;
        if want[3] == 0 {
            want[10..14].fill(0);
        }
        assert_eq!(&out[..n], &want[..]);
    } else {
        assert_eq!(&out[..n], &data[..n]);
    }
    assert_eq!(gd::decode(&out[..n]), Ok(dg));
});
