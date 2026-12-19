//! Receiver statistics and the `VideoReport` the phone sends every 50 ms (spec §7.1). The
//! report drives the PC's rate controller; WS6 encodes it.

use crate::{FrameClose, frame_newer};

/// A report every 50 ms: the fastest reaction for delay-first control, and the uplink traffic
/// also keeps the phone radio awake (spec §16 #12).
pub const REPORT_INTERVAL_US: u64 = 50_000;

/// What the phone saw in one window. Every field is bounded and saturating.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoReport {
    pub report_seq: u16,
    pub window_us: u32,
    pub highest_decoded_frame: Option<u32>,
    pub frames_delivered: u16,
    pub frames_lost: u16,
    pub fragments_expected: u32,
    pub fragments_received: u32,
    pub fragments_lost: u32,
    pub fragments_recovered: u32,
    /// RFC 3550 interarrival jitter of frame transit times, kept across windows.
    pub arrival_jitter_us: u32,
    /// Least and greatest capture-to-complete time of the window's frames (0 when none).
    pub delay_min_us: u32,
    pub delay_max_us: u32,
    pub decode_time_max_us: u32,
}

/// Builds `VideoReport`s from reassembler and decoder events.
#[derive(Debug, Default)]
pub struct ReportBuilder {
    window_start_us: Option<u64>,
    window: VideoReport,
    delay_seen: bool,
    next_seq: u16,
    /// Jitter scaled by 16 (RFC 3550 A.8).
    jitter16: u64,
    last_transit_us: Option<u64>,
    highest_decoded: Option<u32>,
}

impl ReportBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_close(&mut self, ev: FrameClose) {
        let w = &mut self.window;
        match ev {
            FrameClose::Delivered { recovered, .. } => {
                w.frames_delivered = w.frames_delivered.saturating_add(1);
                w.fragments_recovered = w.fragments_recovered.saturating_add(recovered);
            }
            FrameClose::Lost { .. } => w.frames_lost = w.frames_lost.saturating_add(1),
        }
    }

    /// From `Reassembler::fragment_accounting`.
    pub fn on_fragments(&mut self, expected: u32, received: u32) {
        let w = &mut self.window;
        w.fragments_expected = w.fragments_expected.saturating_add(expected);
        w.fragments_received = w.fragments_received.saturating_add(received);
        w.fragments_lost = w
            .fragments_lost
            .saturating_add(expected.saturating_sub(received));
    }

    /// From a `CompleteFrame`: transit `completed − capture` (0 when the clocks disagree).
    pub fn on_frame_complete(&mut self, capture_time_us: u64, completed_at_us: u64) {
        let transit = completed_at_us.saturating_sub(capture_time_us);
        if let Some(last) = self.last_transit_us {
            let d = transit.abs_diff(last);
            self.jitter16 = (self.jitter16 + d).saturating_sub((self.jitter16 + 8) >> 4);
        }
        self.last_transit_us = Some(transit);
        let t = u32::try_from(transit).unwrap_or(u32::MAX);
        let w = &mut self.window;
        if self.delay_seen {
            w.delay_min_us = w.delay_min_us.min(t);
            w.delay_max_us = w.delay_max_us.max(t);
        } else {
            self.delay_seen = true;
            w.delay_min_us = t;
            w.delay_max_us = t;
        }
    }

    /// From the decoder: one frame decoded in `decode_time_us`.
    pub fn on_decoded(&mut self, frame_id: u32, decode_time_us: u32) {
        if self
            .highest_decoded
            .is_none_or(|h| frame_newer(frame_id, h))
        {
            self.highest_decoded = Some(frame_id);
        }
        let w = &mut self.window;
        w.decode_time_max_us = w.decode_time_max_us.max(decode_time_us);
    }

    /// Forgets the stream position (after `PushOutcome::Resynced`): highest decoded frame and
    /// jitter state. The report sequence and the open window go on, so the PC keeps accepting
    /// reports.
    pub fn reset_stream(&mut self) {
        self.highest_decoded = None;
        self.jitter16 = 0;
        self.last_transit_us = None;
    }

    /// The first call opens the window; then a report once `REPORT_INTERVAL_US` has passed.
    pub fn poll(&mut self, now_us: u64) -> Option<VideoReport> {
        let Some(start) = self.window_start_us else {
            self.window_start_us = Some(now_us);
            return None;
        };
        let elapsed = now_us.saturating_sub(start);
        if elapsed < REPORT_INTERVAL_US {
            return None;
        }
        let mut r = self.window;
        r.report_seq = self.next_seq;
        r.window_us = u32::try_from(elapsed).unwrap_or(u32::MAX);
        r.highest_decoded_frame = self.highest_decoded;
        r.arrival_jitter_us = u32::try_from(self.jitter16 >> 4).unwrap_or(u32::MAX);
        self.next_seq = self.next_seq.wrapping_add(1);
        self.window = VideoReport::default();
        self.delay_seen = false;
        self.window_start_us = Some(now_us);
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FrameClose;

    #[test]
    fn reports_every_50_ms() {
        let mut b = ReportBuilder::new();
        assert_eq!(b.poll(0), None);
        assert_eq!(b.poll(49_999), None);
        let r = b.poll(50_000).expect("report");
        assert_eq!((r.window_us, r.report_seq), (50_000, 0));
        assert_eq!(b.poll(99_999), None);
        let r = b.poll(100_000).expect("report");
        assert_eq!((r.window_us, r.report_seq), (50_000, 1));
    }

    #[test]
    fn jitter_rfc3550_exact() {
        let mut b = ReportBuilder::new();
        b.poll(0);
        b.on_frame_complete(1_000, 11_000);
        b.on_frame_complete(2_000, 14_000);
        let r = b.poll(50_000).expect("report");
        assert_eq!(r.arrival_jitter_us, 125);
        assert_eq!((r.delay_min_us, r.delay_max_us), (10_000, 12_000));
    }

    #[test]
    fn loss_and_recovery_counts() {
        let mut b = ReportBuilder::new();
        b.poll(0);
        b.on_fragments(12, 10);
        b.on_fragments(4, 4);
        b.on_close(FrameClose::Delivered {
            frame_id: 1,
            keyframe: false,
            recovered: 2,
        });
        b.on_close(FrameClose::Lost { frame_id: 0 });
        let r = b.poll(50_000).expect("report");
        assert_eq!(
            (
                r.fragments_expected,
                r.fragments_received,
                r.fragments_lost,
                r.fragments_recovered
            ),
            (16, 14, 2, 2)
        );
        assert_eq!((r.frames_delivered, r.frames_lost), (1, 1));
    }

    #[test]
    fn window_resets_but_jitter_persists() {
        let mut b = ReportBuilder::new();
        b.poll(0);
        b.on_frame_complete(0, 10_000);
        b.on_frame_complete(0, 12_000);
        b.on_fragments(5, 3);
        b.on_decoded(7, 4_000);
        b.on_close(FrameClose::Lost { frame_id: 3 });
        let first = b.poll(50_000).expect("report");
        let second = b.poll(100_000).expect("report");
        assert_eq!(second.arrival_jitter_us, first.arrival_jitter_us);
        assert_eq!(second.highest_decoded_frame, Some(7));
        assert_eq!(
            VideoReport {
                report_seq: 1,
                window_us: 50_000,
                highest_decoded_frame: Some(7),
                arrival_jitter_us: first.arrival_jitter_us,
                ..VideoReport::default()
            },
            second
        );
        // The next transit is compared with the last one of the previous window.
        b.on_frame_complete(0, 12_000);
        assert_eq!(b.poll(150_000).expect("report").arrival_jitter_us, 117);
    }

    #[test]
    fn highest_decoded_across_wrap() {
        let mut b = ReportBuilder::new();
        b.poll(0);
        b.on_decoded(u32::MAX, 1_000);
        b.on_decoded(1, 3_000);
        b.on_decoded(0, 2_000);
        let r = b.poll(50_000).expect("report");
        assert_eq!(r.highest_decoded_frame, Some(1));
        assert_eq!(r.decode_time_max_us, 3_000);
    }

    #[test]
    fn reset_stream_keeps_the_report_sequence() {
        let mut b = ReportBuilder::new();
        b.poll(0);
        b.on_frame_complete(0, 10_000);
        b.on_frame_complete(0, 12_000);
        b.on_decoded(10_000, 1_000);
        assert_eq!(b.poll(50_000).expect("report").report_seq, 0);
        b.reset_stream();
        b.on_decoded(3, 1_000);
        b.on_frame_complete(0, 30_000);
        let r = b.poll(100_000).expect("report");
        assert_eq!(r.report_seq, 1);
        assert_eq!(r.highest_decoded_frame, Some(3));
        assert_eq!(r.arrival_jitter_us, 0);
    }

    #[test]
    fn report_seq_wraps() {
        let mut b = ReportBuilder::new();
        b.poll(0);
        let mut last = 0;
        for i in 1..=65_537u64 {
            last = b.poll(i * 50_000).expect("report").report_seq;
            if i == 65_536 {
                assert_eq!(last, 65_535);
            }
        }
        assert_eq!(last, 0);
    }

    #[test]
    fn delay_saturates_when_clocks_disagree() {
        let mut b = ReportBuilder::new();
        b.poll(0);
        b.on_frame_complete(20_000, 10_000);
        b.on_fragments(1, 5);
        let r = b.poll(50_000).expect("report");
        assert_eq!((r.delay_min_us, r.delay_max_us), (0, 0));
        assert_eq!(r.fragments_lost, 0);
    }
}
