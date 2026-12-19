//! Sender-side delay-first rate controller (spec §5 "Bitrate", §16 #10): backs off at the
//! first sign of queuing (local send queue over one frame, rising one-way delay, lost frames,
//! a decoder that cannot keep up, or a silent phone), creeps up slowly when clean, adapts FEC to
//! the measured loss and walks 1080p60 → 720p60 → 720p30 with hysteresis.
//!
//! Integer arithmetic only, all state in fixed fields, no clock reads.

use crate::fec::{MAX_FEC_PCT, MIN_FEC_PCT};
use crate::{VideoReport, frame_newer, seq16_newer};

pub const MIN_BITRATE_BPS: u32 = 3_000_000;
pub const MAX_BITRATE_BPS: u32 = 25_000_000;
pub const START_BITRATE_BPS: u32 = 10_000_000;
/// Queuing delay (report `delay_min_us` over the 10 s baseline) that counts as overuse.
pub const OVERUSE_DELAY_US: u32 = 10_000;
/// Queuing delay that counts as severe overuse.
pub const SEVERE_DELAY_US: u32 = 30_000;
/// Window over which a decoder that misses every frame period counts as overloaded.
pub const DECODE_OVERLOAD_US: u64 = 1_000_000;
/// A phone silent this long counts as overuse.
pub const REPORT_TIMEOUT_US: u64 = 500_000;
/// Frames sent this long ago and still not decoded mean nothing gets through (a silent blackout:
/// the phone cannot count frames it never saw).
pub const BLACKOUT_US: u64 = 250_000;
const SENT_RING: usize = 64;
/// Least time between two decreases.
pub const DECREASE_HOLD_US: u64 = 200_000;
/// Clean time before (and between) increases.
pub const INCREASE_HOLD_US: u64 = 1_000_000;
/// Time at a step's cap with no overuse before stepping up.
pub const STEP_UP_CLEAN_US: u64 = 5_000_000;
/// Least time after a step down before stepping up.
pub const STEP_DOWN_DWELL_US: u64 = 10_000_000;
/// FEC falls one point per this much time while the target is lower.
pub const FEC_DECAY_US: u64 = 1_000_000;

const BASELINE_SECONDS: usize = 10;

/// Resolution and frame rate, lowest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum QualityStep {
    P720p30,
    P720p60,
    P1080p60,
}

impl QualityStep {
    pub fn fps(self) -> u32 {
        match self {
            Self::P720p30 => 30,
            Self::P720p60 | Self::P1080p60 => 60,
        }
    }

    pub fn height(self) -> u32 {
        match self {
            Self::P1080p60 => 1080,
            Self::P720p60 | Self::P720p30 => 720,
        }
    }

    /// Below this bitrate the controller steps down.
    pub fn floor_bps(self) -> u32 {
        match self {
            Self::P1080p60 => 8_000_000,
            Self::P720p60 => 5_000_000,
            Self::P720p30 => MIN_BITRATE_BPS,
        }
    }

    /// Highest bitrate at this step.
    pub fn cap_bps(self) -> u32 {
        match self {
            Self::P1080p60 => MAX_BITRATE_BPS,
            Self::P720p60 => 12_000_000,
            Self::P720p30 => 7_000_000,
        }
    }

    fn down(self) -> Self {
        match self {
            Self::P1080p60 => Self::P720p60,
            Self::P720p60 | Self::P720p30 => Self::P720p30,
        }
    }

    fn up(self) -> Self {
        match self {
            Self::P720p30 => Self::P720p60,
            Self::P720p60 | Self::P1080p60 => Self::P1080p60,
        }
    }
}

/// What the encoder should use for the next frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateDecision {
    pub bitrate_bps: u32,
    pub fec_pct: u8,
    pub step: QualityStep,
}

/// Delay-first rate, FEC and resolution control for one video stream.
#[derive(Debug)]
pub struct RateController {
    bitrate: u32,
    step: QualityStep,
    limit: QualityStep,
    fec_pct: u8,
    fec_target: u8,
    fec_since_us: u64,
    /// Latest time seen on any call.
    now_us: u64,
    last_decrease_us: Option<u64>,
    /// Last overuse or bitrate change: increases wait `INCREASE_HOLD_US` after it.
    quiet_since_us: u64,
    at_cap_since_us: Option<u64>,
    last_step_down_us: Option<u64>,
    last_report_us: u64,
    last_seq: Option<u16>,
    /// Minimum `delay_min_us` of each of the last 10 seconds (`u32::MAX` = none).
    baseline: [u32; BASELINE_SECONDS],
    baseline_second: u64,
    decode_over_since_us: Option<u64>,
    /// The latest accepted report measured severe queuing delay: every cut is severe until a
    /// report says otherwise.
    report_severe: bool,
    /// The last frames sent: `(frame_id, sent_us)`, oldest overwritten.
    sent: [(u32, u64); SENT_RING],
    sent_len: usize,
    sent_next: usize,
}

impl RateController {
    /// 10 Mbps, 1080p60, FEC 10 %.
    pub fn new(now_us: u64) -> Self {
        Self {
            bitrate: START_BITRATE_BPS,
            step: QualityStep::P1080p60,
            limit: QualityStep::P1080p60,
            fec_pct: MIN_FEC_PCT,
            fec_target: MIN_FEC_PCT,
            fec_since_us: now_us,
            now_us,
            last_decrease_us: None,
            quiet_since_us: now_us,
            at_cap_since_us: None,
            last_step_down_us: None,
            last_report_us: now_us,
            last_seq: None,
            baseline: [u32::MAX; BASELINE_SECONDS],
            baseline_second: now_us / 1_000_000,
            decode_over_since_us: None,
            report_severe: false,
            sent: [(0, 0); SENT_RING],
            sent_len: 0,
            sent_next: 0,
        }
    }

    pub fn bitrate_bps(&self) -> u32 {
        self.bitrate
    }

    /// Highest step allowed (screen or decoder limits, "save battery"). Applied at once; a
    /// lower limit counts as a step down for the step-up dwell.
    pub fn limit_step(&mut self, max: QualityStep) {
        self.limit = max;
        if self.step > max {
            self.step = max;
            self.bitrate = self.bitrate.min(max.cap_bps());
            self.last_step_down_us = Some(self.now_us);
            self.at_cap_since_us = None;
            self.quiet_since_us = self.now_us;
        }
    }

    /// One report from the phone. Duplicates and older `report_seq` are ignored, unless no
    /// report was accepted for `REPORT_TIMEOUT_US` (the phone may have restarted its numbering).
    pub fn on_report(&mut self, r: &VideoReport, now_us: u64) {
        self.see(now_us);
        let silent = now_us.saturating_sub(self.last_report_us) >= REPORT_TIMEOUT_US;
        if !silent && self.last_seq.is_some_and(|s| !seq16_newer(r.report_seq, s)) {
            return;
        }
        self.last_seq = Some(r.report_seq);
        self.last_report_us = now_us;

        // FEC from fragment loss: rises at once, decays in `decide`.
        let loss_pm = if r.fragments_expected == 0 {
            0
        } else {
            u64::from(r.fragments_lost) * 1000 / u64::from(r.fragments_expected)
        };
        let target =
            (u64::from(MIN_FEC_PCT) + 2 * loss_pm.div_ceil(10)).min(u64::from(MAX_FEC_PCT));
        self.fec_target = target as u8;
        if self.fec_target >= self.fec_pct {
            self.fec_pct = self.fec_target;
            self.fec_since_us = now_us;
        }

        // Frames lost and none delivered: the link carries nothing at this rate.
        let mut severe = r.frames_lost > 0 && r.frames_delivered == 0;
        severe |= self.blackout(r.highest_decoded_frame, now_us);
        let mut overuse = r.frames_lost > 0;

        if r.frames_delivered > 0 {
            let baseline = self.update_baseline(r.delay_min_us, now_us);
            let queuing = r.delay_min_us.saturating_sub(baseline);
            overuse |= queuing > OVERUSE_DELAY_US;
            severe |= queuing > SEVERE_DELAY_US;
        }

        let decode_limit = 1_000_000 / self.step.fps();
        if r.decode_time_max_us > decode_limit {
            let start = *self
                .decode_over_since_us
                .get_or_insert(now_us.saturating_sub(u64::from(r.window_us)));
            overuse |= now_us.saturating_sub(start) >= DECODE_OVERLOAD_US;
        } else {
            self.decode_over_since_us = None;
        }

        self.report_severe = severe;
        if overuse || severe {
            self.overuse(severe, now_us);
        }
    }

    /// One frame handed to the transport.
    pub fn on_frame_sent(&mut self, frame_id: u32, now_us: u64) {
        self.see(now_us);
        self.sent[self.sent_next] = (frame_id, now_us);
        self.sent_next = (self.sent_next + 1) % SENT_RING;
        self.sent_len = (self.sent_len + 1).min(SENT_RING);
    }

    /// True when a frame sent `BLACKOUT_US` ago is still newer than anything decoded.
    fn blackout(&self, decoded: Option<u32>, now_us: u64) -> bool {
        self.sent[..self.sent_len].iter().any(|&(id, at)| {
            decoded.is_none_or(|d| frame_newer(id, d)) && now_us.saturating_sub(at) >= BLACKOUT_US
        })
    }

    /// Local send-queue depth, sampled just before the new frame is queued.
    pub fn on_queue(&mut self, queued_bytes: u32, now_us: u64) {
        self.see(now_us);
        let frame = self.frame_bytes();
        if queued_bytes > frame {
            self.overuse(queued_bytes > 3 * frame, now_us);
        }
    }

    /// The encoder produced a frame too large to fragment. A cut held by `DECREASE_HOLD_US` is
    /// skipped; the next oversized frame cuts again.
    pub fn on_oversized_frame(&mut self, now_us: u64) {
        self.see(now_us);
        self.overuse(false, now_us);
    }

    /// Called once per encoded frame.
    pub fn decide(&mut self, now_us: u64) -> RateDecision {
        self.see(now_us);
        if now_us.saturating_sub(self.last_report_us) >= REPORT_TIMEOUT_US {
            self.overuse(false, now_us);
        }
        let cap = self.step.cap_bps();
        if now_us.saturating_sub(self.quiet_since_us) >= INCREASE_HOLD_US && self.bitrate < cap {
            self.bitrate = (u64::from(self.bitrate) * 105 / 100).min(u64::from(cap)) as u32;
            self.quiet_since_us = now_us;
        }
        if self.bitrate >= cap {
            let since = *self.at_cap_since_us.get_or_insert(now_us);
            let dwell_ok = self
                .last_step_down_us
                .is_none_or(|t| now_us.saturating_sub(t) >= STEP_DOWN_DWELL_US);
            if now_us.saturating_sub(since) >= STEP_UP_CLEAN_US
                && dwell_ok
                && self.step < self.limit
            {
                self.step = self.step.up();
                self.at_cap_since_us = None;
                self.quiet_since_us = now_us;
            }
        }
        if self.fec_pct > self.fec_target
            && now_us.saturating_sub(self.fec_since_us) >= FEC_DECAY_US
        {
            self.fec_pct -= 1;
            self.fec_since_us = now_us;
        }
        RateDecision {
            bitrate_bps: self.bitrate,
            fec_pct: self.fec_pct,
            step: self.step,
        }
    }

    fn see(&mut self, now_us: u64) {
        self.now_us = self.now_us.max(now_us);
    }

    fn frame_bytes(&self) -> u32 {
        self.bitrate / 8 / self.step.fps()
    }

    fn overuse(&mut self, severe: bool, now_us: u64) {
        let severe = severe || self.report_severe;
        self.quiet_since_us = now_us;
        self.at_cap_since_us = None;
        if self
            .last_decrease_us
            .is_some_and(|t| now_us.saturating_sub(t) < DECREASE_HOLD_US)
        {
            return;
        }
        self.last_decrease_us = Some(now_us);
        let pct: u64 = if severe { 70 } else { 85 };
        let mut next = (u64::from(self.bitrate) * pct / 100) as u32;
        if next < self.step.floor_bps() && self.step > QualityStep::P720p30 {
            self.step = self.step.down();
            self.last_step_down_us = Some(now_us);
            next = next.min(self.step.cap_bps());
        }
        self.bitrate = next.max(MIN_BITRATE_BPS);
    }

    /// Folds `delay_min_us` into the per-second minima and returns the 10 s minimum.
    fn update_baseline(&mut self, delay_min_us: u32, now_us: u64) -> u32 {
        let second = now_us / 1_000_000;
        if second > self.baseline_second {
            let skipped = (second - self.baseline_second).min(BASELINE_SECONDS as u64);
            for s in 1..=skipped {
                self.baseline[((self.baseline_second + s) % BASELINE_SECONDS as u64) as usize] =
                    u32::MAX;
            }
            self.baseline_second = second;
        }
        let slot = &mut self.baseline[(self.baseline_second % BASELINE_SECONDS as u64) as usize];
        *slot = (*slot).min(delay_min_us);
        self.baseline.iter().copied().min().unwrap_or(delay_min_us)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use QualityStep::*;

    /// A clean report: one frame delivered at `delay` µs, no loss.
    fn report(seq: u16, delay: u32) -> VideoReport {
        VideoReport {
            report_seq: seq,
            window_us: 50_000,
            frames_delivered: 3,
            fragments_expected: 100,
            fragments_received: 100,
            delay_min_us: delay,
            delay_max_us: delay,
            decode_time_max_us: 4_000,
            ..VideoReport::default()
        }
    }

    /// Clean reports every 50 ms and a decision every 10 ms over `(from, to]`; returns the
    /// next report sequence.
    fn run_clean(c: &mut RateController, mut seq: u16, from: u64, to: u64) -> u16 {
        let mut t = from;
        while t < to {
            t += 10_000;
            if t.is_multiple_of(50_000) {
                c.on_report(&report(seq, 5_000), t);
                seq = seq.wrapping_add(1);
            }
            c.decide(t);
        }
        seq
    }

    fn rate(c: &mut RateController, now: u64) -> u32 {
        c.decide(now).bitrate_bps
    }

    #[test]
    fn starts_at_10_mbps_1080p60_fec_10() {
        let mut c = RateController::new(0);
        assert_eq!(
            c.decide(0),
            RateDecision {
                bitrate_bps: 10_000_000,
                fec_pct: 10,
                step: P1080p60
            }
        );
        assert_eq!(
            (MIN_BITRATE_BPS, MAX_BITRATE_BPS, START_BITRATE_BPS),
            (3_000_000, 25_000_000, 10_000_000)
        );
    }

    #[test]
    fn step_table_exact() {
        assert_eq!(
            (P1080p60.floor_bps(), P1080p60.cap_bps()),
            (8_000_000, 25_000_000)
        );
        assert_eq!(
            (P720p60.floor_bps(), P720p60.cap_bps()),
            (5_000_000, 12_000_000)
        );
        assert_eq!(
            (P720p30.floor_bps(), P720p30.cap_bps()),
            (3_000_000, 7_000_000)
        );
        assert_eq!((P1080p60.fps(), P720p60.fps(), P720p30.fps()), (60, 60, 30));
        assert_eq!(
            (P1080p60.height(), P720p60.height(), P720p30.height()),
            (1080, 720, 720)
        );
        assert!(P720p30 < P720p60 && P720p60 < P1080p60);
    }

    #[test]
    fn queue_over_one_frame_backs_off() {
        let mut c = RateController::new(0);
        c.on_queue(20_833, 0);
        assert_eq!(rate(&mut c, 0), 10_000_000);
        c.on_queue(20_834, 0);
        assert_eq!(rate(&mut c, 0), 8_500_000);
    }

    #[test]
    fn decrease_hold_200_ms() {
        let mut c = RateController::new(0);
        let mut changes = Vec::new();
        let mut last = rate(&mut c, 0);
        for t in (0..=400_000).step_by(50_000) {
            c.on_queue(1_000_000, t);
            let now = rate(&mut c, t);
            if now != last {
                changes.push(t);
                last = now;
            }
        }
        assert_eq!(changes, [0, 200_000, 400_000]);
    }

    #[test]
    fn severe_queue_cuts_30_pct() {
        let mut c = RateController::new(0);
        c.on_queue(3 * 20_833 + 1, 0);
        assert_eq!(rate(&mut c, 0), 7_000_000);
    }

    fn after_baseline(delay: u32) -> u32 {
        let mut c = RateController::new(0);
        c.on_report(&report(0, 4_000), 50_000);
        c.on_report(&report(1, delay), 100_000);
        rate(&mut c, 100_000)
    }

    #[test]
    fn queuing_delay_rule() {
        assert_eq!(after_baseline(14_000), 10_000_000);
        assert_eq!(after_baseline(14_001), 8_500_000);
        assert_eq!(after_baseline(34_000), 8_500_000);
        assert_eq!(after_baseline(34_001), 7_000_000);
    }

    #[test]
    fn report_without_frames_has_no_delay() {
        let mut c = RateController::new(0);
        c.on_report(&report(0, 20_000), 50_000);
        let empty = VideoReport {
            report_seq: 1,
            window_us: 50_000,
            ..VideoReport::default()
        };
        c.on_report(&empty, 100_000);
        c.on_report(&report(2, 20_000), 150_000);
        assert_eq!(rate(&mut c, 150_000), 10_000_000);
    }

    #[test]
    fn severe_delay_holds_until_the_next_report() {
        // The latest report measured severe queuing: the next cut is severe whatever
        // triggers it, until a report says otherwise.
        let mut c = RateController::new(0);
        c.on_report(&report(0, 4_000), 50_000);
        c.on_queue(20_834, 100_000);
        assert_eq!(c.bitrate_bps(), 8_500_000);
        c.on_report(&report(1, 34_001), 150_000);
        assert_eq!(c.bitrate_bps(), 8_500_000);
        c.on_queue(20_834, 300_000);
        assert_eq!(c.bitrate_bps(), 5_950_000);
        c.on_report(&report(2, 4_000), 350_000);
        c.on_queue(20_834, 500_000);
        assert_eq!(c.bitrate_bps(), 5_057_500);
    }

    #[test]
    fn baseline_forgets_after_10_s() {
        let mut c = RateController::new(0);
        c.on_report(&report(0, 4_000), 50_000);
        c.on_report(&report(1, 20_000), 9_000_000);
        assert_eq!(c.bitrate_bps(), 8_500_000);
        let mut c = RateController::new(0);
        c.on_report(&report(0, 4_000), 50_000);
        c.on_report(&report(1, 20_000), 11_000_000);
        assert_eq!(c.bitrate_bps(), 10_000_000);
    }

    #[test]
    fn steps_down_through_720p60_to_720p30() {
        let mut c = RateController::new(0);
        let mut seen_720p60 = false;
        let mut seen_720p30 = false;
        for i in 0..100u64 {
            let t = i * 200_000;
            c.on_queue(u32::MAX, t);
            let d = c.decide(t);
            if d.bitrate_bps < 8_000_000 && !seen_720p60 {
                assert_eq!(d.step, P720p60);
                seen_720p60 = true;
            }
            if d.bitrate_bps < 5_000_000 && !seen_720p30 {
                assert_eq!(d.step, P720p30);
                seen_720p30 = true;
            }
            assert!(d.bitrate_bps >= 3_000_000);
        }
        assert!(seen_720p30);
        assert_eq!(c.decide(20_000_000).bitrate_bps, 3_000_000);
    }

    #[test]
    fn increase_5_pct_per_s_after_1_s_clean() {
        let mut c = RateController::new(0);
        let seq = run_clean(&mut c, 0, 0, 990_000);
        assert_eq!(c.bitrate_bps(), 10_000_000);
        let seq = run_clean(&mut c, seq, 990_000, 1_000_000);
        assert_eq!(c.bitrate_bps(), 10_500_000);
        let seq = run_clean(&mut c, seq, 1_000_000, 1_990_000);
        assert_eq!(c.bitrate_bps(), 10_500_000);
        run_clean(&mut c, seq, 1_990_000, 2_000_000);
        assert_eq!(c.bitrate_bps(), 11_025_000);
    }

    #[test]
    fn increase_waits_1_s_after_overuse() {
        let mut c = RateController::new(0);
        let seq = run_clean(&mut c, 0, 0, 700_000);
        c.on_queue(20_834, 700_000);
        assert_eq!(c.bitrate_bps(), 8_500_000);
        let seq = run_clean(&mut c, seq, 700_000, 1_690_000);
        assert_eq!(c.bitrate_bps(), 8_500_000);
        run_clean(&mut c, seq, 1_690_000, 1_700_000);
        assert_eq!(c.bitrate_bps(), 8_925_000);
    }

    /// Runs clean until the bitrate first sits at the step's cap; returns (time, seq).
    fn run_to_cap(c: &mut RateController, mut seq: u16, mut t: u64) -> (u64, u16) {
        while c.bitrate_bps() < c.decide(t).step.cap_bps() {
            seq = run_clean(c, seq, t, t + 10_000);
            t += 10_000;
        }
        (t, seq)
    }

    #[test]
    fn step_up_needs_5_s_at_cap_and_10_s_dwell() {
        // 5 s at the cap (the dwell is long over by then).
        let mut c = RateController::new(0);
        c.on_queue(u32::MAX, 0);
        assert_eq!(c.decide(0).step, P720p60);
        let (at_cap, seq) = run_to_cap(&mut c, 0, 0);
        assert!(at_cap >= 10_000_000);
        assert_eq!(c.bitrate_bps(), 12_000_000);
        let seq = run_clean(&mut c, seq, at_cap, at_cap + 4_990_000);
        assert_eq!(c.decide(at_cap + 4_990_000).step, P720p60);
        run_clean(&mut c, seq, at_cap + 4_990_000, at_cap + 5_000_000);
        let d = c.decide(at_cap + 5_000_000);
        assert_eq!((d.step, d.bitrate_bps), (P1080p60, 12_000_000));

        // At the cap for 5 s but the last step down is younger than 10 s.
        let mut c = RateController::new(0);
        c.limit_step(P720p60);
        let (at_cap, seq) = run_to_cap(&mut c, 0, 0);
        assert!(at_cap < 5_000_000);
        c.limit_step(P1080p60);
        let seq = run_clean(&mut c, seq, at_cap, 9_990_000);
        assert_eq!(c.decide(9_990_000).step, P720p60);
        run_clean(&mut c, seq, 9_990_000, 10_000_000);
        assert_eq!(c.decide(10_000_000).step, P1080p60);
    }

    #[test]
    fn never_steps_above_the_limit() {
        let mut c = RateController::new(0);
        c.limit_step(P720p60);
        run_clean(&mut c, 0, 0, 30_000_000);
        let d = c.decide(30_000_000);
        assert_eq!((d.step, d.bitrate_bps), (P720p60, 12_000_000));
    }

    #[test]
    fn limit_step_caps_immediately() {
        let mut c = RateController::new(0);
        c.limit_step(P720p30);
        let d = c.decide(0);
        assert_eq!((d.step, d.bitrate_bps), (P720p30, 7_000_000));
    }

    #[test]
    fn fec_follows_loss() {
        let lossy = |seq: u16, lost: u32| VideoReport {
            fragments_expected: 1_000,
            fragments_received: 1_000 - lost,
            fragments_lost: lost,
            ..report(seq, 5_000)
        };
        let mut c = RateController::new(0);
        for (seq, lost, want) in [
            (0u16, 0u32, 10u8),
            (1, 1, 12),
            (2, 10, 12),
            (3, 11, 14),
            (4, 50, 20),
        ] {
            c.on_report(&lossy(seq, lost), 50_000 * u64::from(seq + 1));
            assert_eq!(
                c.decide(50_000 * u64::from(seq + 1)).fec_pct,
                want,
                "{lost} ‰"
            );
        }
        let t0 = 250_000;
        c.on_report(&lossy(5, 0), t0);
        assert_eq!(c.decide(t0 + 999_999).fec_pct, 20);
        assert_eq!(c.decide(t0 + 1_000_000).fec_pct, 19);
        assert_eq!(c.decide(t0 + 1_999_999).fec_pct, 19);
        assert_eq!(c.decide(t0 + 2_000_000).fec_pct, 18);
    }

    fn decode_reports(c: &mut RateController, decode: impl Fn(u64) -> u32) {
        for i in 1..=20u64 {
            let r = VideoReport {
                decode_time_max_us: decode(i),
                ..report(i as u16, 5_000)
            };
            c.on_report(&r, i * 50_000);
        }
    }

    #[test]
    fn decoder_overload_steps_down() {
        let mut c = RateController::new(0);
        decode_reports(&mut c, |_| 16_666);
        assert_eq!(c.bitrate_bps(), 10_000_000);
        let mut c = RateController::new(0);
        decode_reports(&mut c, |i| if i == 20 { 30_000 } else { 16_667 });
        assert_eq!(c.bitrate_bps(), 8_500_000);
        let mut c = RateController::new(0);
        decode_reports(&mut c, |i| if i < 20 { 16_667 } else { 16_000 });
        assert_eq!(c.bitrate_bps(), 10_000_000);
        let mut c = RateController::new(0);
        decode_reports(&mut c, |i| if i == 10 { 16_000 } else { 16_667 });
        assert_eq!(c.bitrate_bps(), 10_000_000);
    }

    #[test]
    fn nothing_through_is_severe() {
        // Frames lost and none delivered in a window: the link carries nothing, cut hard.
        let blackout = VideoReport {
            frames_lost: 3,
            ..VideoReport::default()
        };
        let mut c = RateController::new(0);
        c.on_report(&blackout, 50_000);
        assert_eq!(c.bitrate_bps(), 7_000_000);
        // Some frames still get through: an ordinary cut.
        let mut c = RateController::new(0);
        c.on_report(
            &VideoReport {
                frames_lost: 1,
                ..report(0, 5_000)
            },
            50_000,
        );
        assert_eq!(c.bitrate_bps(), 8_500_000);
    }

    #[test]
    fn frame_loss_is_overuse() {
        let mut c = RateController::new(0);
        c.on_report(
            &VideoReport {
                frames_lost: 1,
                ..report(0, 5_000)
            },
            50_000,
        );
        assert_eq!(c.bitrate_bps(), 8_500_000);
    }

    #[test]
    fn stale_and_duplicate_reports_ignored() {
        let lossy = |seq: u16| VideoReport {
            frames_lost: 1,
            ..report(seq, 5_000)
        };
        let mut c = RateController::new(0);
        c.on_report(&lossy(5), 0);
        assert_eq!(c.bitrate_bps(), 8_500_000);
        c.on_report(&lossy(5), 200_000);
        c.on_report(&lossy(4), 250_000);
        assert_eq!(c.bitrate_bps(), 8_500_000);
        c.on_report(&lossy(6), 400_000);
        assert_eq!(c.bitrate_bps(), 7_225_000);
    }

    #[test]
    fn phone_restart_resyncs_report_seq() {
        let lossy = |seq: u16| VideoReport {
            frames_lost: 1,
            ..report(seq, 5_000)
        };
        let mut c = RateController::new(0);
        c.on_report(&report(1_000, 5_000), 0);
        // Within the timeout an older sequence is a stale report.
        c.on_report(&lossy(0), 499_999);
        assert_eq!(c.bitrate_bps(), 10_000_000);
        // After it, the phone restarted: its new numbering is accepted.
        c.on_report(&lossy(0), 500_000);
        assert_eq!(c.bitrate_bps(), 8_500_000);
        c.on_report(&lossy(1), 800_000);
        assert_eq!(c.bitrate_bps(), 7_225_000);
    }

    #[test]
    fn silence_from_phone_backs_off() {
        let mut c = RateController::new(0);
        assert_eq!(rate(&mut c, 499_999), 10_000_000);
        assert_eq!(rate(&mut c, 500_000), 8_500_000);
        assert_eq!(rate(&mut c, 699_999), 8_500_000);
        assert_eq!(rate(&mut c, 700_000), 7_225_000);
        assert_eq!(rate(&mut c, 900_000), 6_141_250);
    }

    /// Frames sent every 16 667 µs from `from` (ids from `first`) while reports say the phone
    /// decoded nothing newer than `decoded` and lost nothing it could see.
    fn blackout(c: &mut RateController, first: u32, from: u64, to: u64, decoded: Option<u32>) {
        let mut t = from;
        let mut id = first;
        let mut seq = first as u16;
        while t < to {
            c.on_frame_sent(id, t);
            id += 1;
            if t % 50_000 < 16_667 {
                let r = VideoReport {
                    report_seq: seq,
                    window_us: 50_000,
                    highest_decoded_frame: decoded,
                    ..VideoReport::default()
                };
                c.on_report(&r, t);
                seq += 1;
            }
            t += 16_667;
        }
    }

    #[test]
    fn silent_total_loss_is_severe() {
        // Every fragment vanishes: reports keep coming but nothing new is decoded.
        let mut c = RateController::new(0);
        blackout(&mut c, 10, 0, 240_000, Some(9));
        assert_eq!(c.bitrate_bps(), 10_000_000);
        blackout(&mut c, 30, 260_000, 300_000, Some(9));
        assert_eq!(c.bitrate_bps(), 7_000_000);
    }

    #[test]
    fn decoding_lag_or_a_still_window_is_not_loss() {
        // Frames decoded ~100 ms after they are sent: normal lag.
        let mut c = RateController::new(0);
        let mut seq = 0u16;
        for i in 0..300u32 {
            let t = u64::from(i) * 16_667;
            c.on_frame_sent(i, t);
            if i % 3 == 0 && i >= 6 {
                let r = VideoReport {
                    highest_decoded_frame: Some(i - 6),
                    ..report(seq, 5_000)
                };
                c.on_report(&r, t);
                seq += 1;
            }
        }
        assert_eq!(c.bitrate_bps(), 10_000_000);
        // A still window: the PC sends nothing new, the phone has decoded all of it.
        let mut c = RateController::new(0);
        c.on_frame_sent(5, 0);
        for s in 0..20u16 {
            let r = VideoReport {
                report_seq: s,
                window_us: 50_000,
                highest_decoded_frame: Some(5),
                ..VideoReport::default()
            };
            c.on_report(&r, 50_000 * u64::from(s + 1));
        }
        assert_eq!(c.bitrate_bps(), 10_000_000);
    }

    #[test]
    fn oversized_frame_cuts_bitrate() {
        let mut c = RateController::new(0);
        c.on_oversized_frame(0);
        assert_eq!(rate(&mut c, 0), 8_500_000);
    }

    #[test]
    fn bitrate_never_above_25_mbps() {
        let mut c = RateController::new(0);
        run_clean(&mut c, 0, 0, 60_000_000);
        let d = c.decide(60_000_000);
        assert_eq!((d.step, d.bitrate_bps), (P1080p60, 25_000_000));
    }
}
