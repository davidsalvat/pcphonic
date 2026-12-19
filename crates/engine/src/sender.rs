//! Phone side: microphone callback -> whole frames -> ring -> datagrams.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use pcphonic_proto::wire::{AudioHeader, MAX_FRAME_SAMPLES, SAMPLE_RATE, encode_audio};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::frame::Frame;

const MICROS: u64 = 1_000_000;

/// Creates the two halves of the sender. `frame_len` is clamped to `1..=MAX_FRAME_SAMPLES`.
pub fn sender(frame_len: usize, ring_frames: usize) -> (CaptureSide, SendSide) {
    let frame_len = frame_len.clamp(1, MAX_FRAME_SAMPLES);
    let (producer, consumer) = RingBuffer::new(ring_frames.max(1));
    let overruns = Arc::new(AtomicU64::new(0));
    (
        CaptureSide {
            producer,
            overruns: Arc::clone(&overruns),
            frame_len,
            next_seq: 0,
            partial: Frame::empty(),
            filled: 0,
        },
        SendSide {
            consumer,
            overruns,
            encode_failures: 0,
            buf: Frame::empty(),
        },
    )
}

/// Audio-callback half. Never allocates, locks or blocks.
pub struct CaptureSide {
    producer: Producer<Frame>,
    overruns: Arc<AtomicU64>,
    frame_len: usize,
    next_seq: u32,
    partial: Frame,
    filled: usize,
}

impl CaptureSide {
    /// Accumulates `samples` into whole frames and queues each completed frame.
    /// `first_sample_time_us` is the phone-clock time of `samples[0]`.
    /// A frame that does not fit in the ring is dropped and counted as an overrun.
    pub fn push_samples(&mut self, samples: &[i16], first_sample_time_us: u64) {
        let mut idx = 0;
        while idx < samples.len() {
            if self.filled == 0 {
                self.partial.capture_time_us = first_sample_time_us
                    + (idx as u64).saturating_mul(MICROS) / u64::from(SAMPLE_RATE);
            }
            let take = (self.frame_len - self.filled).min(samples.len() - idx);
            self.partial.samples[self.filled..self.filled + take]
                .copy_from_slice(&samples[idx..idx + take]);
            self.filled += take;
            idx += take;
            if self.filled == self.frame_len {
                self.partial.seq = self.next_seq;
                self.partial.len = self.frame_len as u16;
                self.next_seq = self.next_seq.wrapping_add(1);
                if self.producer.push(self.partial).is_err() {
                    self.overruns.fetch_add(1, Ordering::Relaxed);
                }
                self.filled = 0;
            }
        }
    }
}

/// Network-thread half.
pub struct SendSide {
    consumer: Consumer<Frame>,
    overruns: Arc<AtomicU64>,
    encode_failures: u64,
    buf: Frame,
}

impl SendSide {
    /// Encodes the next queued frame into `out`, stamping `now_us` (phone clock) as its send time.
    /// Returns the datagram length, or `None` when nothing is queued or `out` is too small.
    pub fn next_datagram(&mut self, now_us: u64, out: &mut [u8]) -> Option<usize> {
        self.buf = self.consumer.pop().ok()?;
        let header = AudioHeader {
            seq: self.buf.seq,
            capture_time_us: self.buf.capture_time_us,
            send_time_us: now_us,
            sample_rate: SAMPLE_RATE,
            samples: self.buf.len,
        };
        match encode_audio(&header, self.buf.pcm(), out) {
            Ok(n) => Some(n),
            Err(_) => {
                self.encode_failures += 1;
                None
            }
        }
    }

    /// Frames popped but lost because `out` was too small or the frame could not be encoded.
    pub fn encode_failures(&self) -> u64 {
        self.encode_failures
    }

    /// Frames lost because the ring was full when the microphone callback finished one.
    pub fn overruns(&self) -> u64 {
        self.overruns.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcphonic_proto::wire::{Packet, decode, pcm_samples};

    #[test]
    fn capture_side_builds_whole_frames_from_odd_bursts() {
        let (mut cap, mut send) = sender(480, 16);
        let t0 = 5_000_000u64;
        let mut sent = 0usize;
        let mut chunks = vec![192usize; 5];
        chunks.extend([480; 3]);
        let total: usize = chunks.iter().sum();
        let mut counter = 0i16;
        for c in chunks {
            let data: Vec<i16> = (0..c)
                .map(|_| {
                    counter = counter.wrapping_add(1);
                    counter
                })
                .collect();
            cap.push_samples(&data, t0 + (sent as u64) * 1_000_000 / 48_000);
            sent += c;
        }
        let mut out = [0u8; 1500];
        let mut frames = 0;
        let mut expect = 1i16;
        while let Some(n) = send.next_datagram(9_000_000, &mut out) {
            let Packet::Audio { header, pcm_le } = decode(&out[..n]).unwrap() else {
                panic!("not audio");
            };
            assert_eq!(header.seq, frames);
            assert_eq!(header.samples, 480);
            assert_eq!(header.send_time_us, 9_000_000);
            assert_eq!(
                header.capture_time_us,
                t0 + u64::from(frames) * 480 * 1_000_000 / 48_000
            );
            for s in pcm_samples(pcm_le) {
                assert_eq!(s, expect);
                expect = expect.wrapping_add(1);
            }
            frames += 1;
        }
        assert_eq!(frames as usize, total / 480);
        assert_eq!(send.overruns(), 0);
    }

    #[test]
    fn encode_failure_is_counted() {
        let (mut cap, mut send) = sender(480, 4);
        cap.push_samples(&[0; 480], 0);
        let mut small = [0u8; 10];
        assert_eq!(send.next_datagram(0, &mut small), None);
        assert_eq!(send.encode_failures(), 1);
    }

    #[test]
    fn full_ring_counts_overruns() {
        let (mut cap, send) = sender(480, 2);
        cap.push_samples(&[0; 480 * 5], 0);
        assert_eq!(send.overruns(), 3);
    }
}
