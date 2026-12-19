//! Any QUIC datagram from a peer: decoding never panics, and a decoded MicEvent or PoseSample
//! re-encodes to the bytes it came from (extra trailing bytes are ignored by the decoder).
#![no_main]

use libfuzzer_sys::fuzz_target;
use pcphonic_proto::datagram::{self, Datagram, MIC_EVENT_LEN, POSE_SAMPLE_LEN};

fuzz_target!(|data: &[u8]| {
    match datagram::decode(data) {
        Ok(Datagram::MicEvent(e)) => {
            let mut out = [0u8; MIC_EVENT_LEN];
            let n = datagram::encode_mic_event(&e, &mut out).expect("a MicEvent fits its length");
            assert_eq!(&out[..n], &data[..MIC_EVENT_LEN]);
        }
        Ok(Datagram::Pose(p)) => {
            let mut out = [0u8; POSE_SAMPLE_LEN];
            let n = datagram::encode_pose(&p, &mut out).expect("a PoseSample fits its length");
            assert_eq!(&out[..n], &data[..POSE_SAMPLE_LEN]);
        }
        _ => {}
    }
});
