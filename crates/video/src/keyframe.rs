//! Keyframe policy: the phone asks for a recovery point when the picture breaks, at once and
//! then at most every 500 ms while still broken; the PC forces at most one per 500 ms. The
//! sender answers by restarting the intra-refresh wave or with an IDR (decided in G0).

use crate::{FrameClose, frame_newer};

/// Least time between two keyframe requests (phone) or two forced recovery points (PC).
pub const KEYFRAME_MIN_INTERVAL_US: u64 = 500_000;

/// Phone side: decides when to send a `KeyframeRequest`.
#[derive(Debug, Default)]
pub struct KeyframeRequester {
    seen_first: bool,
    broken: bool,
    /// Newest frame whose loss (or non-recovery start) broke the picture.
    last_loss: u32,
    ask_now: bool,
    last_request_us: u64,
}

impl KeyframeRequester {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one frame close from the reassembler.
    pub fn on_close(&mut self, ev: FrameClose, _now_us: u64) {
        match ev {
            FrameClose::Lost { frame_id } => self.break_at(frame_id),
            FrameClose::Delivered {
                frame_id, keyframe, ..
            } => {
                let first = !self.seen_first;
                self.seen_first = true;
                if first && !keyframe {
                    self.break_at(frame_id);
                } else if keyframe && self.broken && frame_newer(frame_id, self.last_loss) {
                    self.broken = false;
                    self.ask_now = false;
                }
            }
        }
    }

    /// True when one `KeyframeRequest` should be sent now.
    pub fn poll(&mut self, now_us: u64) -> bool {
        if !self.broken {
            return false;
        }
        if self.ask_now || now_us.saturating_sub(self.last_request_us) >= KEYFRAME_MIN_INTERVAL_US {
            self.ask_now = false;
            self.last_request_us = now_us;
            return true;
        }
        false
    }

    pub fn is_broken(&self) -> bool {
        self.broken
    }

    /// Forgets the stream (new stream or session).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn break_at(&mut self, frame_id: u32) {
        if !self.broken {
            self.broken = true;
            self.ask_now = true;
            self.last_loss = frame_id;
        } else if frame_newer(frame_id, self.last_loss) {
            self.last_loss = frame_id;
        }
    }
}

/// PC side: honours at most one forced recovery point per 500 ms; extra requests inside the
/// window are absorbed, not queued.
#[derive(Debug, Default)]
pub struct KeyframeGate {
    last_forced_us: Option<u64>,
}

impl KeyframeGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// True when the encoder should force a recovery point now.
    pub fn on_request(&mut self, now_us: u64) -> bool {
        let open = self
            .last_forced_us
            .is_none_or(|t| now_us.saturating_sub(t) >= KEYFRAME_MIN_INTERVAL_US);
        if open {
            self.last_forced_us = Some(now_us);
        }
        open
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FrameClose;

    fn delivered(frame_id: u32, keyframe: bool) -> FrameClose {
        FrameClose::Delivered {
            frame_id,
            keyframe,
            recovered: 0,
        }
    }

    #[test]
    fn burst_loss_asks_once_then_every_500_ms() {
        let mut k = KeyframeRequester::new();
        k.on_close(delivered(0, true), 0);
        let mut asks = Vec::new();
        let mut t = 0u64;
        let mut lost = 10u32;
        while t <= 1_200_000 {
            if t <= 150_000 && lost <= 19 {
                k.on_close(FrameClose::Lost { frame_id: lost }, t);
                lost += 1;
            }
            if k.poll(t) {
                asks.push(t);
            }
            t += 16_667;
        }
        assert!(k.is_broken());
        let first_after = |from: u64| (0..).map(|i| i * 16_667).find(|&x| x >= from).expect("t");
        assert_eq!(asks, [0, first_after(500_000), first_after(1_000_000)]);
        k.on_close(delivered(25, true), t);
        assert!(!k.is_broken());
        for i in 0..100 {
            assert!(!k.poll(t + i * 100_000));
        }
    }

    #[test]
    fn stale_recovery_point_does_not_heal() {
        let mut k = KeyframeRequester::new();
        k.on_close(delivered(28, true), 0);
        k.on_close(FrameClose::Lost { frame_id: 30 }, 0);
        k.on_close(delivered(29, true), 0);
        assert!(k.is_broken());
        assert!(k.poll(0));
    }

    #[test]
    fn first_frame_not_keyframe_asks() {
        let mut k = KeyframeRequester::new();
        k.on_close(delivered(0, false), 0);
        assert!(k.poll(0));
        assert!(!k.poll(1));
        k.on_close(delivered(1, true), 2);
        assert!(!k.is_broken());
        k.reset();
        k.on_close(delivered(500, false), 3);
        assert!(k.poll(3));
    }

    #[test]
    fn healthy_stream_never_asks() {
        let mut k = KeyframeRequester::new();
        for id in 0..1_000u32 {
            let t = u64::from(id) * 16_667;
            k.on_close(delivered(id, id == 0), t);
            assert!(!k.poll(t));
        }
    }

    #[test]
    fn healed_then_broken_again_asks_at_once() {
        let mut k = KeyframeRequester::new();
        k.on_close(delivered(0, true), 0);
        k.on_close(FrameClose::Lost { frame_id: 1 }, 0);
        assert!(k.poll(0));
        k.on_close(delivered(2, true), 10);
        k.on_close(FrameClose::Lost { frame_id: 3 }, 20);
        assert!(k.poll(20));
    }

    #[test]
    fn gate_honours_once_per_500_ms() {
        let mut g = KeyframeGate::new();
        assert!(g.on_request(0));
        assert!(!g.on_request(499_999));
        assert!(g.on_request(500_000));
        assert!(!g.on_request(500_001));
        g.reset();
        assert!(g.on_request(500_002));
    }
}
