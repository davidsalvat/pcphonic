//! Sender side: cuts one access unit into data fragments plus Reed–Solomon parity (crate docs,
//! "Wire layout"). Everything lives in one arena allocated in `new()`.

use crate::fec::{FecEncoder, FecError, parity_count};
use crate::{
    AU_LEN_PREFIX, AccessUnit, FLAG_END_OF_FRAME, FLAG_KEYFRAME, Fragment, FragmentHeader,
    MAX_ACCESS_UNIT, MAX_DATA_FRAGMENTS, MAX_FRAGMENT_PAYLOAD, MAX_PARITY_FRAGMENTS,
};

const S: usize = MAX_FRAGMENT_PAYLOAD;

/// Why an access unit was not fragmented. Nothing is half-written: the next call starts clean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FragmentError {
    #[error("empty access unit")]
    Empty,
    #[error("access unit of {len} bytes exceeds the largest frame")]
    FrameTooLarge { len: usize },
    #[error("parity encoding failed")]
    Fec(FecError),
}

/// Data fragments for an access unit of `au_len` bytes: `ceil((au_len + 4) / 1140)`.
pub fn data_fragment_count(au_len: usize) -> usize {
    (au_len + AU_LEN_PREFIX).div_ceil(S)
}

/// Owns the shard arena and the parity encoder of one video stream.
pub struct Fragmenter {
    stream_id: u8,
    arena: Vec<u8>,
    fec: FecEncoder,
}

impl Fragmenter {
    /// Allocates the `(512 + 103) × 1140`-byte arena and warms up the encoder.
    pub fn new(stream_id: u8) -> Self {
        Self {
            stream_id,
            arena: vec![0; (MAX_DATA_FRAGMENTS + MAX_PARITY_FRAGMENTS) * S],
            fec: FecEncoder::new(),
        }
    }

    /// Lays out `[len u32 LE][access unit][zeros]`, encodes `parity_count(k, fec_pct)` parity
    /// shards, and returns the batch in send order (data then parity).
    pub fn fragment(
        &mut self,
        au: &AccessUnit<'_>,
        fec_pct: u8,
    ) -> Result<FragmentBatch<'_>, FragmentError> {
        let len = au.data.len();
        if len == 0 {
            return Err(FragmentError::Empty);
        }
        if len > MAX_ACCESS_UNIT {
            return Err(FragmentError::FrameTooLarge { len });
        }
        let k = data_fragment_count(len);
        let m = parity_count(k, fec_pct);
        let (data, rest) = self.arena.split_at_mut(k * S);
        // `len ≤ MAX_ACCESS_UNIT < u32::MAX`.
        data[..AU_LEN_PREFIX].copy_from_slice(&(len as u32).to_le_bytes());
        data[AU_LEN_PREFIX..AU_LEN_PREFIX + len].copy_from_slice(au.data);
        // Never trust old arena bytes: they feed the parity.
        data[AU_LEN_PREFIX + len..].fill(0);
        self.fec
            .encode(data, k, &mut rest[..m * S])
            .map_err(FragmentError::Fec)?;
        let flags = if au.keyframe { FLAG_KEYFRAME } else { 0 };
        Ok(FragmentBatch {
            arena: &self.arena[..(k + m) * S],
            header: FragmentHeader {
                stream_id: self.stream_id,
                frame_id: au.frame_id,
                frag_index: 0,
                // k ≤ 512 and m ≤ 103.
                frag_count: k as u16,
                fec_count: m as u16,
                capture_time_us: au.capture_time_us,
                flags,
            },
            last_len: AU_LEN_PREFIX + len - (k - 1) * S,
        })
    }
}

/// The fragments of one frame, borrowed from the fragmenter's arena.
#[derive(Clone, Copy, Debug)]
pub struct FragmentBatch<'a> {
    arena: &'a [u8],
    header: FragmentHeader,
    last_len: usize,
}

impl<'a> FragmentBatch<'a> {
    /// All fragments, `k + m`.
    pub fn len(&self) -> usize {
        usize::from(self.header.frag_count) + usize::from(self.header.fec_count)
    }

    /// Never true: a batch holds at least one data and one parity fragment.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn data_count(&self) -> u16 {
        self.header.frag_count
    }

    pub fn parity_count(&self) -> u16 {
        self.header.fec_count
    }

    /// Fragment `i` (`0..k` data, `k..k + m` parity).
    pub fn get(&self, i: usize) -> Option<Fragment<'a>> {
        let n = self.len();
        if i >= n {
            return None;
        }
        let k = usize::from(self.header.frag_count);
        let take = if i == k - 1 { self.last_len } else { S };
        let payload = self.arena.get(i * S..i * S + take)?;
        let mut header = self.header;
        header.frag_index = i as u16;
        if i == n - 1 {
            header.flags |= FLAG_END_OF_FRAME;
        }
        Some(Fragment { header, payload })
    }

    /// Data `0..k` then parity: the send order (WS5 paces them).
    pub fn iter(&self) -> impl Iterator<Item = Fragment<'a>> + use<'a> {
        let batch = *self;
        (0..batch.len()).filter_map(move |i| batch.get(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fec::parity_count;
    use crate::{FLAG_END_OF_FRAME, FLAG_KEYFRAME, MAX_ACCESS_UNIT};
    use proptest::prelude::*;

    fn au(data: &[u8], keyframe: bool) -> AccessUnit<'_> {
        AccessUnit {
            data,
            frame_id: 77,
            capture_time_us: 123_456,
            keyframe,
        }
    }

    #[test]
    fn fragment_counts_at_the_boundary() {
        assert_eq!(data_fragment_count(1136), 1);
        assert_eq!(data_fragment_count(1137), 2);
        assert_eq!(data_fragment_count(583_676), 512);
    }

    #[test]
    fn layout_and_header() {
        let data: Vec<u8> = (0..3000u32).map(|i| (i % 251) as u8).collect();
        let mut f = Fragmenter::new(4);
        for keyframe in [false, true] {
            let batch = f.fragment(&au(&data, keyframe), 10).expect("fragment");
            assert_eq!(batch.len(), 4);
            assert_eq!((batch.data_count(), batch.parity_count()), (3, 1));
            let frags: Vec<_> = batch.iter().collect();
            let lens: Vec<_> = frags.iter().map(|f| f.payload.len()).collect();
            assert_eq!(lens, [1140, 1140, 724, 1140]);
            assert_eq!(frags[0].payload[..4], 3000u32.to_le_bytes());
            assert_eq!(frags[0].payload[4..], data[..1136]);
            for (i, fr) in frags.iter().enumerate() {
                let h = fr.header;
                assert_eq!(
                    (h.stream_id, h.frame_id, h.capture_time_us),
                    (4, 77, 123_456)
                );
                assert_eq!(
                    (h.frag_count, h.fec_count, usize::from(h.frag_index)),
                    (3, 1, i)
                );
                assert_eq!(h.flags & FLAG_END_OF_FRAME != 0, i == 3);
                assert_eq!(h.flags & FLAG_KEYFRAME != 0, keyframe);
            }
            assert!(batch.get(4).is_none());
        }
    }

    #[test]
    fn empty_access_unit_is_an_error() {
        let mut f = Fragmenter::new(0);
        assert_eq!(
            f.fragment(&au(&[], false), 10).err(),
            Some(FragmentError::Empty)
        );
    }

    #[test]
    fn oversized_access_unit_is_rejected_cleanly() {
        let mut f = Fragmenter::new(0);
        let big = vec![1u8; MAX_ACCESS_UNIT + 1];
        assert_eq!(
            f.fragment(&au(&big, true), 20).err(),
            Some(FragmentError::FrameTooLarge { len: 583_677 })
        );
        let small = vec![9u8; 2000];
        let batch = f.fragment(&au(&small, false), 10).expect("fragment");
        assert_eq!(batch.len(), 3);
        let frags: Vec<_> = batch.iter().collect();
        assert_eq!(frags[0].payload[..4], 2000u32.to_le_bytes());
        assert_eq!(frags[1].payload.len(), 4 + 2000 - 1140);
        assert!(frags.iter().all(|f| f.validate().is_ok()));
    }

    #[test]
    fn padding_is_zeroed_after_a_larger_frame() {
        let mut f = Fragmenter::new(0);
        let _ = f
            .fragment(&au(&vec![0xFFu8; 5000], false), 10)
            .expect("big");
        let a = f.fragment(&au(&[1, 2, 3], false), 10).expect("small");
        let parity_a: Vec<u8> = a.get(1).expect("parity").payload.to_vec();
        let mut g = Fragmenter::new(0);
        let b = g.fragment(&au(&[1, 2, 3], false), 10).expect("fresh");
        assert_eq!(parity_a, b.get(1).expect("parity").payload);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]
        #[test]
        fn every_fragment_validates(len in 1usize..=60_000, pct: u8, fill: u8) {
            let data = vec![fill; len];
            let mut f = Fragmenter::new(1);
            let batch = f.fragment(&au(&data, false), pct).expect("fragment");
            let k = data_fragment_count(len);
            prop_assert_eq!(usize::from(batch.data_count()), k);
            prop_assert_eq!(usize::from(batch.parity_count()), parity_count(k, pct));
            prop_assert_eq!(batch.iter().count(), batch.len());
            for fr in batch.iter() {
                prop_assert!(fr.validate().is_ok());
            }
        }
    }
}
