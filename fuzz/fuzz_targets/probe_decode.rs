//! Any UDP datagram reaching the discovery port: decoding never panics, and a decoded
//! datagram re-encodes to no more bytes than it came in.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pcphonic_proto::{decode_discovery, encode_discovery};

fuzz_target!(|data: &[u8]| {
    if let Ok(d) = decode_discovery(data) {
        let mut out = [0u8; 64];
        let n = encode_discovery(&d, &mut out).expect("decoded datagram re-encodes");
        assert!(n <= data.len());
        assert_eq!(decode_discovery(&out[..n]), Ok(d));
    }
});
