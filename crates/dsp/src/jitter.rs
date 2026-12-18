//! Jitter buffer: reorders frames that arrive out of order and reports missing ones
//! so the decoder can perform packet loss concealment (Opus PLC).
//!
//! Initial version with a fixed delay in frames. The adaptive version will adjust `target`
//! based on the measured jitter (see docs/DESIGN.md §4).

use std::collections::BTreeMap;

/// Result of requesting the next frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Pop<T> {
    /// Frame available in order.
    Frame(T),
    /// The expected frame did not arrive in time: generate concealment.
    Lost,
    /// Still filling the buffer: output silence.
    Buffering,
}

#[derive(Debug)]
pub struct JitterBuffer<T> {
    frames: BTreeMap<u32, T>,
    /// Number of frames accumulated before playback starts.
    target: usize,
    next_seq: Option<u32>,
    playing: bool,
}

impl<T> JitterBuffer<T> {
    pub fn new(target: usize) -> Self {
        Self {
            frames: BTreeMap::new(),
            target: target.max(1),
            next_seq: None,
            playing: false,
        }
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Inserts a frame. Late frames (already played or given up as lost) are dropped.
    pub fn push(&mut self, seq: u32, frame: T) -> bool {
        if let Some(next) = self.next_seq
            && seq_lt(seq, next)
        {
            return false;
        }
        self.frames.entry(seq).or_insert(frame);
        true
    }

    /// Called once per frame period from the audio thread.
    pub fn pop(&mut self) -> Pop<T> {
        if !self.playing {
            if self.frames.len() < self.target {
                return Pop::Buffering;
            }
            self.playing = true;
            // The oldest in circular order (the counter may have wrapped around).
            self.next_seq = self
                .frames
                .keys()
                .copied()
                .find(|&k| !self.frames.keys().any(|&o| seq_lt(o, k)));
        }
        let Some(next) = self.next_seq else {
            return Pop::Buffering;
        };
        self.next_seq = Some(next.wrapping_add(1));
        match self.frames.remove(&next) {
            Some(f) => Pop::Frame(f),
            None if self.frames.is_empty() => {
                // Fully drained: refill instead of chaining losses.
                self.playing = false;
                self.next_seq = None;
                Pop::Buffering
            }
            None => Pop::Lost,
        }
    }
}

/// `a < b` in circular sequence-number arithmetic.
fn seq_lt(a: u32, b: u32) -> bool {
    a != b && b.wrapping_sub(a) < u32::MAX / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_until_filled() {
        let mut jb = JitterBuffer::new(2);
        jb.push(10, 'a');
        assert_eq!(jb.pop(), Pop::Buffering);
        jb.push(11, 'b');
        assert_eq!(jb.pop(), Pop::Frame('a'));
        assert_eq!(jb.pop(), Pop::Frame('b'));
    }

    #[test]
    fn reorders() {
        let mut jb = JitterBuffer::new(3);
        jb.push(2, 'c');
        jb.push(0, 'a');
        jb.push(1, 'b');
        assert_eq!(jb.pop(), Pop::Frame('a'));
        assert_eq!(jb.pop(), Pop::Frame('b'));
        assert_eq!(jb.pop(), Pop::Frame('c'));
    }

    #[test]
    fn marks_gaps_as_lost() {
        let mut jb = JitterBuffer::new(2);
        jb.push(0, 'a');
        jb.push(2, 'c');
        assert_eq!(jb.pop(), Pop::Frame('a'));
        assert_eq!(jb.pop(), Pop::Lost);
        assert_eq!(jb.pop(), Pop::Frame('c'));
    }

    #[test]
    fn drops_late_frames() {
        let mut jb = JitterBuffer::new(1);
        jb.push(5, 'a');
        assert_eq!(jb.pop(), Pop::Frame('a'));
        assert!(!jb.push(4, 'z'));
        assert!(!jb.push(5, 'z'));
        assert!(jb.push(6, 'b'));
    }

    #[test]
    fn counter_wraps_around() {
        let mut jb = JitterBuffer::new(2);
        jb.push(u32::MAX, 'a');
        jb.push(0, 'b');
        assert_eq!(jb.pop(), Pop::Frame('a'));
        assert_eq!(jb.pop(), Pop::Frame('b'));
    }
}
