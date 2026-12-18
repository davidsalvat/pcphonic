//! Any text a QR scanner can hand to the app: parsing never panics, and whatever parses
//! re-encodes and parses back to the same info.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pcphonic_proto::PairingInfo;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(info) = PairingInfo::parse(text) {
        let uri = info.to_uri().expect("parsed info re-encodes");
        assert_eq!(PairingInfo::parse(&uri), Ok(info));
    }
});
