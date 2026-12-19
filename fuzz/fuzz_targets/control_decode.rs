//! A control stream receive buffer: frames decoded in a loop never panic, and every decoded
//! message re-encodes and decodes back to itself.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pcphonic_proto::{Decoded, decode_frame, encode_frame};

fuzz_target!(|data: &[u8]| {
    let mut rest = data;
    while let Ok(Some((decoded, used))) = decode_frame(rest) {
        assert!(used > 0 && used <= rest.len());
        rest = &rest[used..];
        if let Decoded::Msg(msg) = decoded {
            let mut out = Vec::new();
            encode_frame(&msg, &mut out).expect("decoded message re-encodes");
            let again = decode_frame(&out).expect("re-encoded frame decodes");
            assert_eq!(again, Some((Decoded::Msg(msg), out.len())));
        }
    }
});
