//! One video fragment: its header and a borrowed payload, and the checks a receiver runs
//! before trusting it. The wire encoding lives in `crates/proto` (WS6).

use crate::{MAX_DATA_FRAGMENTS, MAX_FRAGMENT_PAYLOAD, MAX_PARITY_FRAGMENTS};

/// The frame is a recovery point: an IDR, or the last frame of an intra-refresh wave after
/// which the picture is whole again.
pub const FLAG_KEYFRAME: u8 = 0b01;
/// Set on the fragment with the highest index (`n − 1`). The receiver never depends on it.
pub const FLAG_END_OF_FRAME: u8 = 0b10;

/// Header fields of a `VideoFragment` (spec §7.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FragmentHeader {
    pub stream_id: u8,
    pub frame_id: u32,
    /// `0..k` for data, `k..k + m` for parity.
    pub frag_index: u16,
    /// Data fragment count `k`.
    pub frag_count: u16,
    /// Parity fragment count `m`.
    pub fec_count: u16,
    pub capture_time_us: u64,
    pub flags: u8,
}

/// A fragment as sent or received: header plus a payload borrowed from the sender's arena or
/// the received datagram.
#[derive(Clone, Copy, Debug)]
pub struct Fragment<'a> {
    pub header: FragmentHeader,
    pub payload: &'a [u8],
}

/// One encoded frame handed to the fragmenter.
#[derive(Clone, Copy, Debug)]
pub struct AccessUnit<'a> {
    pub data: &'a [u8],
    pub frame_id: u32,
    pub capture_time_us: u64,
    /// A recovery point (see [`FLAG_KEYFRAME`]).
    pub keyframe: bool,
}

/// Why a fragment cannot belong to any well-formed frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FragmentInvalid {
    #[error("frame has no data fragments")]
    NoData,
    #[error("too many data fragments")]
    TooManyData,
    #[error("too many parity fragments")]
    TooManyParity,
    #[error("fragment index out of range")]
    IndexOutOfRange,
    #[error("payload longer than a fragment")]
    PayloadTooLong,
    #[error("payload length does not match its position")]
    WrongPayloadLen,
    #[error("empty payload")]
    EmptyPayload,
}

impl Fragment<'_> {
    /// Checks the header and payload length against the layout rules. Sums are in `u32`, so no
    /// `u16` wrap can occur.
    pub fn validate(&self) -> Result<(), FragmentInvalid> {
        let h = &self.header;
        let k = usize::from(h.frag_count);
        let m = usize::from(h.fec_count);
        if k == 0 {
            return Err(FragmentInvalid::NoData);
        }
        if k > MAX_DATA_FRAGMENTS {
            return Err(FragmentInvalid::TooManyData);
        }
        // The sender never sends more parity than data (FEC ≤ 20 %); refusing it also keeps the
        // decoder inside the shapes its warm-up covers.
        if m > MAX_PARITY_FRAGMENTS || m > k {
            return Err(FragmentInvalid::TooManyParity);
        }
        if u32::from(h.frag_index) >= self.total() {
            return Err(FragmentInvalid::IndexOutOfRange);
        }
        let len = self.payload.len();
        if len > MAX_FRAGMENT_PAYLOAD {
            return Err(FragmentInvalid::PayloadTooLong);
        }
        if len == 0 {
            return Err(FragmentInvalid::EmptyPayload);
        }
        let last_data = usize::from(h.frag_index) == k - 1;
        if !last_data && len != MAX_FRAGMENT_PAYLOAD {
            return Err(FragmentInvalid::WrongPayloadLen);
        }
        Ok(())
    }

    /// True for a parity fragment (`frag_index ≥ k`).
    pub fn is_parity(&self) -> bool {
        self.header.frag_index >= self.header.frag_count
    }

    /// Total fragments of the frame, `k + m`.
    pub fn total(&self) -> u32 {
        u32::from(self.header.frag_count) + u32::from(self.header.fec_count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_ACCESS_UNIT, MAX_FRAGMENT_PAYLOAD, MAX_PARITY_FRAGMENTS};
    use proptest::prelude::*;

    #[test]
    fn max_access_unit_is_583_676() {
        assert_eq!(MAX_ACCESS_UNIT, 583_676);
        assert_eq!(MAX_FRAGMENT_PAYLOAD % 2, 0);
    }

    #[test]
    fn parity_cap_is_20_pct_of_max_data() {
        assert_eq!(MAX_PARITY_FRAGMENTS, (512usize * 20).div_ceil(100));
    }

    fn hdr(k: u16, m: u16, index: u16) -> FragmentHeader {
        FragmentHeader {
            stream_id: 0,
            frame_id: 1,
            frag_index: index,
            frag_count: k,
            fec_count: m,
            capture_time_us: 0,
            flags: 0,
        }
    }

    fn check(k: u16, m: u16, index: u16, len: usize) -> Result<(), FragmentInvalid> {
        let payload = vec![0u8; len];
        Fragment {
            header: hdr(k, m, index),
            payload: &payload,
        }
        .validate()
    }

    #[test]
    fn validate_rules() {
        assert_eq!(check(0, 1, 0, 1140), Err(FragmentInvalid::NoData));
        assert_eq!(check(512, 1, 0, 1140), Ok(()));
        assert_eq!(check(513, 1, 0, 1140), Err(FragmentInvalid::TooManyData));
        assert_eq!(check(512, 103, 0, 1140), Ok(()));
        assert_eq!(
            check(512, 104, 0, 1140),
            Err(FragmentInvalid::TooManyParity)
        );
        // The sender never sends more parity than data (FEC ≤ 20 %).
        assert_eq!(check(2, 2, 0, 1140), Ok(()));
        assert_eq!(check(1, 2, 0, 1), Err(FragmentInvalid::TooManyParity));
        assert_eq!(check(10, 2, 11, 1140), Ok(()));
        assert_eq!(
            check(10, 2, 12, 1140),
            Err(FragmentInvalid::IndexOutOfRange)
        );
        assert_eq!(check(10, 2, 0, 1140), Ok(()));
        assert_eq!(check(10, 2, 0, 1141), Err(FragmentInvalid::PayloadTooLong));
        assert_eq!(check(10, 2, 9, 1), Ok(()));
        assert_eq!(
            check(10, 2, 10, 1139),
            Err(FragmentInvalid::WrongPayloadLen)
        );
        assert_eq!(check(10, 2, 8, 1139), Err(FragmentInvalid::WrongPayloadLen));
        assert_eq!(check(10, 2, 9, 0), Err(FragmentInvalid::EmptyPayload));
    }

    #[test]
    fn parity_and_total() {
        let p = [0u8; 1140];
        let f = Fragment {
            header: hdr(10, 2, 10),
            payload: &p,
        };
        assert!(f.is_parity());
        assert_eq!(f.total(), 12);
        let f = Fragment {
            header: hdr(10, 2, 9),
            payload: &p,
        };
        assert!(!f.is_parity());
    }

    proptest! {
        #[test]
        fn validate_never_panics(
            stream_id: u8, frame_id: u32, frag_index: u16, frag_count: u16, fec_count: u16,
            capture_time_us: u64, flags: u8,
            payload in proptest::collection::vec(any::<u8>(), 0..=1300),
        ) {
            let header = FragmentHeader {
                stream_id, frame_id, frag_index, frag_count, fec_count, capture_time_us, flags,
            };
            let f = Fragment { header, payload: &payload };
            let _ = f.validate();
            let _ = f.is_parity();
            let _ = f.total();
        }
    }
}
