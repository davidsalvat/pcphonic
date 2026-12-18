//! Any QUIC datagram from a peer: decoding never panics.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pcphonic_proto::datagram;

fuzz_target!(|data: &[u8]| {
    let _ = datagram::decode(data);
});
