//! Datagram buffers for the send thread without a heap allocation per frame (spec §4.6).
//!
//! quinn's `Connection::send_datagram` takes an owned [`bytes::Bytes`] and keeps it until the
//! connection task has copied it into a packet (microseconds later, or when its small send
//! buffer drops it). Allocating a fresh `Vec` per 10 ms frame would put the allocator on the
//! send path; instead every datagram is cut (`split_to`) from one reserved 64 KiB region.
//! When the region is used up, `reserve` *reclaims* it in place, without allocating, as soon
//! as every `Bytes` cut from it has been dropped (quinn sent them long ago: a 64 KiB region
//! holds about 66 Mic frames, 0.66 s of audio). Only if quinn still holds one at that exact
//! moment (e.g. a burst after a stall) does `reserve` fall back to a fresh region: the old one
//! is freed when its last `Bytes` goes. Steady state allocates nothing.

use bytes::BytesMut;

/// Size of the reserved region.
pub const POOL_CAPACITY: usize = 64 * 1024;

/// One reusable region that datagram buffers are cut from.
pub struct DatagramPool {
    buf: BytesMut,
}

impl DatagramPool {
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: BytesMut::with_capacity(capacity),
        }
    }

    /// A zero-filled buffer of `len` bytes cut from the region. Freeze it into `Bytes` for
    /// quinn; the space comes back once that `Bytes` (and every older one) is dropped.
    pub fn take(&mut self, len: usize) -> BytesMut {
        // No-op while the region has room; when it is used up, reclaims it in place if no
        // `Bytes` cut from it is still alive (else allocates a new region, the rare fallback).
        self.buf.reserve(len);
        self.buf.resize(len, 0);
        self.buf.split_to(len)
    }

    /// Start of the free part of the region (tests check that it stays inside one allocation).
    #[cfg(test)]
    fn free_ptr(&self) -> usize {
        self.buf.as_ptr() as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: usize = 985;

    #[test]
    fn take_returns_zeroed_buffers_of_the_asked_length() {
        let mut pool = DatagramPool::new(POOL_CAPACITY);
        let a = pool.take(FRAME);
        let b = pool.take(10);
        assert_eq!((a.len(), b.len()), (FRAME, 10));
        assert!(a.iter().chain(b.iter()).all(|&x| x == 0));
        // Consecutive buffers are adjacent pieces of the same region.
        assert_eq!(a.as_ptr() as usize + FRAME, b.as_ptr() as usize);
    }

    /// After a warm-up, 1 000 more frames (each `Bytes` dropped before the next take, as quinn
    /// does once it has sent the datagram) all come from the same region: nothing is allocated.
    #[test]
    fn pool_does_not_allocate_in_steady_state() {
        let mut pool = DatagramPool::new(POOL_CAPACITY);
        let mut base = usize::MAX;
        // Warm-up: more than one full region, so the first reclaim has happened.
        for i in 0..200u8 {
            let mut b = pool.take(FRAME);
            b[0] = i;
            base = base.min(b.as_ptr() as usize);
            drop(b.freeze());
        }
        for i in 0..1_000u32 {
            let mut b = pool.take(FRAME);
            b[0] = i as u8;
            let p = b.as_ptr() as usize;
            assert!(
                p >= base && p + FRAME <= base + POOL_CAPACITY,
                "frame {i} left the region (allocated)"
            );
            let frozen = b.freeze();
            assert_eq!(frozen[0], i as u8);
            drop(frozen);
        }
        assert!(pool.free_ptr() >= base && pool.free_ptr() <= base + POOL_CAPACITY);
    }

    /// A `Bytes` still held when the region is used up forces a fresh region, and its bytes
    /// stay intact (the old region is not reused under it).
    #[test]
    fn held_bytes_are_never_overwritten() {
        let mut pool = DatagramPool::new(4 * FRAME);
        let mut held = pool.take(FRAME);
        held[..3].copy_from_slice(&[7, 8, 9]);
        let held = held.freeze();
        for _ in 0..20 {
            let mut b = pool.take(FRAME);
            b.fill(0xAA);
            drop(b.freeze());
        }
        assert_eq!(&held[..3], &[7, 8, 9]);
        assert!(held[3..].iter().all(|&x| x == 0));
    }
}
