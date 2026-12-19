//! Reed–Solomon FEC over a frame's fragments (spec §5 "Loss"), wrapping `reed-solomon-simd`.
//!
//! Both coders are built at the largest frame shape and warmed up in `new()`: the crate's work
//! buffers only grow and are handed between its high-rate and low-rate paths on `reset`, so
//! every later call reuses them and allocates nothing (`tests/alloc.rs`). Every shape we use
//! has `m ≤ k ≤ 512` and `m ≤ 103`, and the crate's work size grows with both counts, so the
//! `(512, 103)` warm-up covers all of them.

use crate::{MAX_DATA_FRAGMENTS, MAX_FRAGMENT_PAYLOAD, MAX_PARITY_FRAGMENTS};
use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};

/// Lowest parity share, in percent of the data fragments.
pub const MIN_FEC_PCT: u8 = 10;
/// Highest parity share, in percent of the data fragments.
pub const MAX_FEC_PCT: u8 = 20;

/// Parity fragments for `k` data fragments at `fec_pct` percent (clamped to 10..=20):
/// `max(1, ceil(k · pct / 100))`.
pub fn parity_count(k: usize, fec_pct: u8) -> usize {
    let pct = usize::from(fec_pct.clamp(MIN_FEC_PCT, MAX_FEC_PCT));
    (k * pct).div_ceil(100).max(1)
}

/// FEC failure. Every error of the underlying crate maps to one of these; nothing panics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FecError {
    #[error("fewer than k fragments present")]
    NotEnoughShards,
    #[error("unsupported shard layout")]
    Unsupported,
}

fn map_err(e: reed_solomon_simd::Error) -> FecError {
    match e {
        reed_solomon_simd::Error::NotEnoughShards { .. } => FecError::NotEnoughShards,
        _ => FecError::Unsupported,
    }
}

const BITS: usize = 640;

/// A fixed set of fragment indices `0..640` (at most 615 are used).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FixedMask([u64; BITS / 64]);

impl FixedMask {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `i`; false if it was already marked or is out of range.
    pub fn set(&mut self, i: usize) -> bool {
        if i >= BITS {
            return false;
        }
        let (w, b) = (i / 64, 1u64 << (i % 64));
        let was = self.0[w] & b != 0;
        self.0[w] |= b;
        !was
    }

    pub fn get(&self, i: usize) -> bool {
        i < BITS && self.0[i / 64] & (1u64 << (i % 64)) != 0
    }

    pub fn count(&self) -> u32 {
        self.0.iter().map(|w| w.count_ones()).sum()
    }

    pub fn clear(&mut self) {
        self.0 = [0; BITS / 64];
    }
}

const S: usize = MAX_FRAGMENT_PAYLOAD;

/// Sender-side parity encoder.
pub struct FecEncoder {
    rs: Option<ReedSolomonEncoder>,
}

impl FecEncoder {
    /// Builds at the largest shape and warms up both rate paths (allocates).
    pub fn new() -> Self {
        let rs = ReedSolomonEncoder::new(MAX_DATA_FRAGMENTS, MAX_PARITY_FRAGMENTS, S).ok();
        let mut enc = Self { rs };
        let zeros = vec![0u8; MAX_DATA_FRAGMENTS * S];
        let mut parity = vec![0u8; MAX_PARITY_FRAGMENTS * S];
        let _ = enc.encode(&zeros, MAX_DATA_FRAGMENTS, &mut parity);
        let _ = enc.encode(&zeros[..S], 1, &mut parity[..S]);
        enc
    }

    /// Encodes `k` data shards (`data` is `k × 1140` bytes) into `parity_out.len() / 1140`
    /// parity shards.
    pub fn encode(&mut self, data: &[u8], k: usize, parity_out: &mut [u8]) -> Result<(), FecError> {
        let m = parity_out.len() / S;
        if k == 0 || m == 0 || data.len() != k * S || parity_out.len() != m * S {
            return Err(FecError::Unsupported);
        }
        let rs = self.rs.as_mut().ok_or(FecError::Unsupported)?;
        rs.reset(k, m, S).map_err(map_err)?;
        for shard in data.as_chunks::<S>().0.iter() {
            rs.add_original_shard(shard).map_err(map_err)?;
        }
        let result = rs.encode().map_err(map_err)?;
        for (out, rec) in parity_out
            .as_chunks_mut::<S>()
            .0
            .iter_mut()
            .zip(result.recovery_iter())
        {
            out.copy_from_slice(rec);
        }
        Ok(())
    }
}

impl Default for FecEncoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Receiver-side erasure decoder.
pub struct FecDecoder {
    rs: Option<ReedSolomonDecoder>,
}

impl FecDecoder {
    /// Builds at the largest shape and warms up both rate paths (allocates).
    pub fn new() -> Self {
        let rs = ReedSolomonDecoder::new(MAX_DATA_FRAGMENTS, MAX_PARITY_FRAGMENTS, S).ok();
        let mut dec = Self { rs };
        let mut enc = FecEncoder::new();
        for (k, m) in [(MAX_DATA_FRAGMENTS, MAX_PARITY_FRAGMENTS), (1, 1)] {
            let mut block = vec![0u8; (k + m) * S];
            let (d, p) = block.split_at_mut(k * S);
            let _ = enc.encode(d, k, p);
            let mut present = FixedMask::new();
            for i in m..k + m {
                present.set(i);
            }
            let _ = dec.recover(&mut block, k, m, &present);
        }
        dec
    }

    /// Rebuilds the missing data shards of `block` (`(k + m) × 1140` bytes, shard `i` at
    /// `i × 1140`) from the shards marked in `present`. Returns how many data shards were
    /// rebuilt; on error the block is unchanged.
    pub fn recover(
        &mut self,
        block: &mut [u8],
        k: usize,
        m: usize,
        present: &FixedMask,
    ) -> Result<u32, FecError> {
        if k == 0 || m == 0 || block.len() != (k + m) * S {
            return Err(FecError::Unsupported);
        }
        let rs = self.rs.as_mut().ok_or(FecError::Unsupported)?;
        rs.reset(k, m, S).map_err(map_err)?;
        let (data, parity) = block.split_at_mut(k * S);
        for (i, shard) in data.as_chunks::<S>().0.iter().enumerate() {
            if present.get(i) {
                rs.add_original_shard(i, shard).map_err(map_err)?;
            }
        }
        for (j, shard) in parity.as_chunks::<S>().0.iter().enumerate() {
            if present.get(k + j) {
                rs.add_recovery_shard(j, shard).map_err(map_err)?;
            }
        }
        let result = rs.decode().map_err(map_err)?;
        let mut rebuilt = 0;
        for (i, shard) in result.restored_original_iter() {
            if let Some(dst) = data.get_mut(i * S..(i + 1) * S) {
                dst.copy_from_slice(shard);
                rebuilt += 1;
            }
        }
        Ok(rebuilt)
    }
}

impl Default for FecDecoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_FRAGMENT_PAYLOAD as S;
    use proptest::prelude::*;

    #[test]
    fn parity_count_exact() {
        assert_eq!(parity_count(1, 10), 1);
        assert_eq!(parity_count(10, 10), 1);
        assert_eq!(parity_count(10, 20), 2);
        assert_eq!(parity_count(11, 10), 2);
        assert_eq!(parity_count(512, 10), 52);
        assert_eq!(parity_count(512, 20), 103);
        assert_eq!(parity_count(20, 5), 2);
        assert_eq!(parity_count(20, 50), 4);
    }

    fn data(k: usize, seed: u8) -> Vec<u8> {
        (0..k * S)
            .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
            .collect()
    }

    /// Encodes `k` data shards with `m` parity into a full `(k + m) × S` block.
    fn encoded_block(enc: &mut FecEncoder, k: usize, m: usize, seed: u8) -> Vec<u8> {
        let d = data(k, seed);
        let mut parity = vec![0u8; m * S];
        enc.encode(&d, k, &mut parity).expect("encode");
        let mut block = d;
        block.extend_from_slice(&parity);
        block
    }

    #[test]
    fn recovers_any_missing_data_up_to_m() {
        let (k, m) = (10, 2);
        let mut enc = FecEncoder::new();
        let mut dec = FecDecoder::new();
        let original = encoded_block(&mut enc, k, m, 7);
        for a in 0..k {
            for b in a + 1..k {
                let mut block = original.clone();
                block[a * S..(a + 1) * S].fill(0xEE);
                block[b * S..(b + 1) * S].fill(0xEE);
                let mut present = FixedMask::new();
                for i in (0..k + m).filter(|&i| i != a && i != b) {
                    present.set(i);
                }
                assert_eq!(dec.recover(&mut block, k, m, &present), Ok(2));
                assert_eq!(block[..k * S], original[..k * S], "missing {a} and {b}");
            }
        }
    }

    #[test]
    fn not_enough_shards_is_an_error() {
        let (k, m) = (10, 2);
        let mut enc = FecEncoder::new();
        let mut dec = FecDecoder::new();
        let mut block = encoded_block(&mut enc, k, m, 3);
        for i in [1usize, 4, 6] {
            block[i * S..(i + 1) * S].fill(0xEE);
        }
        let before = block.clone();
        let mut present = FixedMask::new();
        for i in (0..k + m).filter(|i| ![1, 4, 6].contains(i)) {
            present.set(i);
        }
        assert_eq!(
            dec.recover(&mut block, k, m, &present),
            Err(FecError::NotEnoughShards)
        );
        assert_eq!(block[..k * S], before[..k * S]);
    }

    #[test]
    fn mask_basics() {
        let mut mask = FixedMask::new();
        assert!(mask.set(0));
        assert!(mask.set(639));
        assert!(!mask.set(639));
        assert!(mask.get(639) && mask.get(0) && !mask.get(1));
        assert_eq!(mask.count(), 2);
        mask.clear();
        assert_eq!(mask.count(), 0);
        assert!(!mask.get(0));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        #[test]
        fn any_k_of_n_recovers(k in 1usize..=64, pct in 10u8..=20, seed: u8, pick_seed: u64) {
            let m = parity_count(k, pct);
            let n = k + m;
            let mut enc = FecEncoder::new();
            let mut dec = FecDecoder::new();
            let original = encoded_block(&mut enc, k, m, seed);
            // A deterministic shuffle of 0..n from `pick_seed`; the first k are present.
            let mut order: Vec<usize> = (0..n).collect();
            let mut s = pick_seed | 1;
            for i in (1..n).rev() {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                order.swap(i, (s % (i as u64 + 1)) as usize);
            }
            let mut present = FixedMask::new();
            let mut block = original.clone();
            for (pos, &i) in order.iter().enumerate() {
                if pos < k {
                    present.set(i);
                } else {
                    block[i * S..(i + 1) * S].fill(0);
                }
            }
            prop_assert!(dec.recover(&mut block, k, m, &present).is_ok());
            prop_assert_eq!(&block[..k * S], &original[..k * S]);
        }
    }
}
