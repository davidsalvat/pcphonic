//! Any QUIC datagram from a peer: decoding never panics, and a decoded MicEvent re-encodes to
//! the bytes it came from (extra trailing bytes are ignored by the decoder).
#![no_main]

use libfuzzer_sys::fuzz_target;
use pcphonic_proto::datagram::{self, Datagram, MIC_EVENT_LEN};

fuzz_target!(|data: &[u8]| {
    if let Ok(Datagram::MicEvent(e)) = datagram::decode(data) {
        let mut out = [0u8; MIC_EVENT_LEN];
        let n = datagram::encode_mic_event(&e, &mut out).expect("a MicEvent fits its length");
        assert_eq!(&out[..n], &data[..MIC_EVENT_LEN]);
    }
});
