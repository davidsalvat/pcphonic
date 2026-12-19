//! Measurements of one path: a sliding window of probe results and the last throughput burst (§18.3 "measure, then
//! choose").

use std::collections::VecDeque;

/// Probe results older than this are out of the window.
pub const WINDOW_US: u64 = 5_000_000;
/// Most probe results kept per path, so a flood of samples cannot grow memory.
pub const MAX_SAMPLES: usize = 256;
/// A reply later than this is useless for a game: it is counted as lost.
pub const MAX_RTT_US: u64 = 2_000_000;
/// A burst result older than this (two burst periods) is no longer reported.
pub const BURST_VALID_US: u64 = 60_000_000;

/// What became of one probe. The caller declares `Lost` by its own timeout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeOutcome {
    Reply { rtt_us: u64 },
    Lost,
}

/// One probe: when it was sent (shared clock) and what became of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeSample {
    pub sent_us: u64,
    pub outcome: ProbeOutcome,
}

/// One throughput burst: `bytes` delivered in `duration_us`, finished at `at_us`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BurstSample {
    pub at_us: u64,
    pub bytes: u64,
    pub duration_us: u64,
}

/// A path's measurements over the current window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathStats {
    pub replies: u32,
    pub lost: u32,
    /// Nearest-rank 95th percentile of the reply round trips.
    pub p95_rtt_us: Option<u64>,
    /// Mean absolute step between consecutive reply round trips.
    pub jitter_us: Option<u64>,
    pub loss_permille: u16,
    /// Latest time a reply arrived (`sent_us + rtt_us`).
    pub last_reply_us: Option<u64>,
    /// Throughput of the last burst, while it is recent enough.
    pub throughput_kbps: Option<u32>,
}

/// The probe window and last burst of one path.
#[derive(Clone, Debug, Default)]
pub struct PathMeter {
    samples: VecDeque<ProbeSample>,
    burst: Option<BurstSample>,
}

impl PathMeter {
    /// An empty meter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a probe result. A reply slower than [`MAX_RTT_US`] is stored as lost; the oldest sample (by arrival)
    /// makes room once [`MAX_SAMPLES`] are kept.
    pub fn push_probe(&mut self, s: ProbeSample) {
        let outcome = match s.outcome {
            ProbeOutcome::Reply { rtt_us } if rtt_us > MAX_RTT_US => ProbeOutcome::Lost,
            o => o,
        };
        if self.samples.len() >= MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(ProbeSample {
            sent_us: s.sent_us,
            outcome,
        });
    }

    /// Records a burst result; one with `duration_us == 0` is ignored.
    pub fn push_burst(&mut self, b: BurstSample) {
        if b.duration_us > 0 {
            self.burst = Some(b);
        }
    }

    /// The measurements at `now_us`. A sample is in the window while `now_us - sent_us < WINDOW_US` (a sample from the
    /// future, after a clock correction, is in).
    pub fn stats(&self, now_us: u64) -> PathStats {
        let mut rtts: Vec<u64> = Vec::new();
        let mut lost: u32 = 0;
        let mut last_reply: Option<u64> = None;
        let mut jitter_sum: u64 = 0;
        let mut prev: Option<u64> = None;
        for s in self
            .samples
            .iter()
            .filter(|s| now_us.saturating_sub(s.sent_us) < WINDOW_US)
        {
            match s.outcome {
                ProbeOutcome::Reply { rtt_us } => {
                    if let Some(p) = prev {
                        jitter_sum = jitter_sum.saturating_add(p.abs_diff(rtt_us));
                    }
                    prev = Some(rtt_us);
                    rtts.push(rtt_us);
                    let at = s.sent_us.saturating_add(rtt_us);
                    last_reply = Some(last_reply.map_or(at, |l| l.max(at)));
                }
                ProbeOutcome::Lost => lost += 1,
            }
        }
        let n = rtts.len();
        // At most MAX_SAMPLES (256) samples: every count fits a u32.
        let replies = u32::try_from(n).unwrap_or(u32::MAX);
        let jitter_us = (n >= 2).then(|| jitter_sum / (n as u64 - 1));
        // Nearest rank: the ceil(0.95 n)-th smallest (selection, no full sort).
        let p95_rtt_us = (n > 0).then(|| *rtts.select_nth_unstable((95 * n).div_ceil(100) - 1).1);
        let total = u64::from(replies) + u64::from(lost);
        // lost <= total, so the ratio is at most 1000 and fits a u16.
        let loss_permille = (u64::from(lost) * 1000)
            .checked_div(total)
            .map_or(0, |p| p as u16);
        let throughput_kbps = self.burst.and_then(|b| {
            (now_us.saturating_sub(b.at_us) < BURST_VALID_US).then(|| {
                let kbps = u128::from(b.bytes) * 8_000 / u128::from(b.duration_us);
                u32::try_from(kbps).unwrap_or(u32::MAX)
            })
        });
        PathStats {
            replies,
            lost,
            p95_rtt_us,
            jitter_us,
            loss_permille,
            last_reply_us: last_reply,
            throughput_kbps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(sent_us: u64, rtt_us: u64) -> ProbeSample {
        ProbeSample {
            sent_us,
            outcome: ProbeOutcome::Reply { rtt_us },
        }
    }

    fn lost(sent_us: u64) -> ProbeSample {
        ProbeSample {
            sent_us,
            outcome: ProbeOutcome::Lost,
        }
    }

    #[test]
    fn p95_of_1_to_100_ms_is_95_ms() {
        let mut m = PathMeter::new();
        // A fixed shuffle: 37 is coprime with 100, so i * 37 mod 100 visits every value once.
        for i in 0..100u64 {
            m.push_probe(reply(0, ((i * 37) % 100 + 1) * 1_000));
        }
        assert_eq!(m.stats(0).p95_rtt_us, Some(95_000));
    }

    #[test]
    fn p95_of_20_samples_is_the_19th() {
        let mut m = PathMeter::new();
        for ms in 1..=20u64 {
            m.push_probe(reply(0, ms * 1_000));
        }
        assert_eq!(m.stats(0).p95_rtt_us, Some(19_000));
        let mut one = PathMeter::new();
        one.push_probe(reply(0, 7_000));
        assert_eq!(one.stats(0).p95_rtt_us, Some(7_000));
        assert_eq!(PathMeter::new().stats(0).p95_rtt_us, None);
    }

    #[test]
    fn jitter_is_mean_abs_step() {
        let mut m = PathMeter::new();
        for ms in [10, 14, 12, 12] {
            m.push_probe(reply(0, ms * 1_000));
        }
        assert_eq!(m.stats(0).jitter_us, Some(2_000));
        let mut one = PathMeter::new();
        one.push_probe(reply(0, 7_000));
        assert_eq!(one.stats(0).jitter_us, None);
    }

    #[test]
    fn loss_is_permille() {
        let mut m = PathMeter::new();
        (0..3).for_each(|_| m.push_probe(lost(0)));
        (0..7).for_each(|_| m.push_probe(reply(0, 1_000)));
        assert_eq!(m.stats(0).loss_permille, 300);
        let mut n = PathMeter::new();
        n.push_probe(lost(0));
        (0..2).for_each(|_| n.push_probe(reply(0, 1_000)));
        assert_eq!(n.stats(0).loss_permille, 333);
        assert_eq!(PathMeter::new().stats(0).loss_permille, 0);
    }

    #[test]
    fn sample_exactly_window_old_is_dropped() {
        let mut m = PathMeter::new();
        m.push_probe(reply(0, 1_000));
        assert_eq!(m.stats(4_999_999).replies, 1);
        assert_eq!(m.stats(5_000_000).replies, 0);
    }

    #[test]
    fn future_sample_counts_and_clock_backwards_never_panics() {
        let mut m = PathMeter::new();
        m.push_probe(reply(10_000_000, 1_000));
        let s = m.stats(9_000_000);
        assert_eq!(s.replies, 1);
        assert_eq!(s.last_reply_us, Some(10_001_000));
        let _ = m.stats(0);
        m.push_probe(reply(u64::MAX, u64::MAX));
        let _ = m.stats(0);
    }

    #[test]
    fn rtt_over_2s_is_lost() {
        let mut m = PathMeter::new();
        m.push_probe(reply(0, 2_000_001));
        assert_eq!(m.stats(0).lost, 1);
        assert_eq!(m.stats(0).replies, 0);
        let mut n = PathMeter::new();
        n.push_probe(reply(0, 2_000_000));
        assert_eq!(n.stats(0).replies, 1);
    }

    #[test]
    fn meter_keeps_at_most_256_samples() {
        let mut m = PathMeter::new();
        // The first 44 are lost, the rest replies: the 44 must be the ones evicted.
        (0..44).for_each(|_| m.push_probe(lost(0)));
        (0..256).for_each(|_| m.push_probe(reply(0, 1_000)));
        let s = m.stats(0);
        assert_eq!(s.replies + s.lost, 256);
        assert_eq!(s.lost, 0);
    }

    #[test]
    fn burst_kbps_and_expiry() {
        let mut m = PathMeter::new();
        m.push_burst(BurstSample {
            at_us: 0,
            bytes: 125_000,
            duration_us: 50_000,
        });
        assert_eq!(m.stats(59_999_999).throughput_kbps, Some(20_000));
        assert_eq!(m.stats(60_000_000).throughput_kbps, None);
        m.push_burst(BurstSample {
            at_us: 1,
            bytes: 1,
            duration_us: 0,
        });
        assert_eq!(m.stats(59_999_999).throughput_kbps, Some(20_000));
        m.push_burst(BurstSample {
            at_us: 0,
            bytes: u64::MAX,
            duration_us: 1,
        });
        assert_eq!(m.stats(0).throughput_kbps, Some(u32::MAX));
    }
}
