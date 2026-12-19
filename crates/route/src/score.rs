//! Which paths can carry a flow, which one is best, and when another is clearly better (§18.3: delay first (p95),
//! then loss, then battery; through-a-device penalized; a better path must win by a margin).

use crate::flow::{FlowKind, FlowSpec, PathKind, path_allowed};
use crate::measure::PathStats;

/// Fewest replies in the window before a path is viable.
pub const MIN_REPLIES: u32 = 5;
/// Highest loss a viable path may show: §16 #9 FEC carries 10–20 %, above 20 % even FEC cannot hide it.
pub const MAX_VIABLE_LOSS_PERMILLE: u16 = 200;
/// Delay is compared in 5 ms steps so loss and battery can break near-ties.
pub const DELAY_BUCKET_US: u64 = 5_000;
/// Loss is compared in 1 % steps.
pub const LOSS_BUCKET_PERMILLE: u16 = 10;
/// Added to a through-a-device path's delay: the relay's radio receives and resends every packet (half the air
/// time), which small probes do not show under video load.
pub const VIA_DEVICE_PENALTY_US: u64 = 10_000;
/// A delay-driven switch needs the candidate faster by at least this share of the active path's delay…
pub const SWITCH_MARGIN_PERCENT: u64 = 20;
/// …and by at least this much.
pub const SWITCH_MARGIN_MIN_US: u64 = 5_000;
/// A loss-driven switch needs at least this much less loss.
pub const LOSS_MARGIN_PERMILLE: u16 = 20;
/// A delay-driven switch may not add more loss than this.
pub const LOSS_SLACK_PERMILLE: u16 = 10;

/// Battery cost of a path (lower is better): the cable charges the phone; Wi‑Fi Direct keeps a second radio group
/// up; the internet relay uses mobile data or a second link; through a device spends a third device's radio.
pub fn battery_cost(p: PathKind) -> u8 {
    match p {
        PathKind::UsbCable => 0,
        PathKind::SameLan | PathKind::PcHotspot => 1,
        PathKind::WifiDirect | PathKind::InternetRelay => 2,
        PathKind::ViaDevice(_) => 3,
    }
}

/// The delay the path is judged by: its p95 round trip, plus [`VIA_DEVICE_PENALTY_US`] through a device.
pub fn effective_delay_us(p: PathKind, s: &PathStats) -> Option<u64> {
    let penalty = if p.is_relay_through_device() {
        VIA_DEVICE_PENALTY_US
    } else {
        0
    };
    s.p95_rtt_us.map(|d| d.saturating_add(penalty))
}

/// Whether a path with these measurements can carry a flow of `kind`.
pub fn viable(kind: FlowKind, s: &PathStats) -> bool {
    s.replies >= MIN_REPLIES
        && s.loss_permille <= MAX_VIABLE_LOSS_PERMILLE
        && (kind.min_kbps() == 0 || s.throughput_kbps >= Some(kind.min_kbps()))
}

/// A path's rank; field order is priority, lower is better.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Score {
    pub delay_bucket: u64,
    pub loss_bucket: u16,
    pub battery: u8,
}

/// The path's score, or `None` without a delay measurement.
pub fn score(p: PathKind, s: &PathStats) -> Option<Score> {
    effective_delay_us(p, s).map(|e| Score {
        delay_bucket: e / DELAY_BUCKET_US,
        loss_bucket: s.loss_permille / LOSS_BUCKET_PERMILLE,
        battery: battery_cost(p),
    })
}

/// The best path for the flow among `candidates`, leaving out those `skip` names.
///
/// Only allowed and viable paths count. For video, through-a-device paths count only when no direct path is viable
/// (D8: the phone is not the video relay while a direct path works; every kind but `ViaDevice` is direct, the
/// internet relay included). Ties go to the path declared first in [`PathKind`].
pub fn best<'a>(
    spec: &FlowSpec,
    candidates: impl IntoIterator<Item = (PathKind, &'a PathStats)>,
    skip: impl Fn(PathKind) -> bool,
) -> Option<PathKind> {
    let kept: Vec<(Score, PathKind)> = candidates
        .into_iter()
        .filter(|&(p, s)| path_allowed(spec.kind, spec, p) && viable(spec.kind, s) && !skip(p))
        .filter_map(|(p, s)| score(p, s).map(|sc| (sc, p)))
        .collect();
    let direct_exists = kept.iter().any(|(_, p)| !p.is_relay_through_device());
    kept.into_iter()
        .filter(|(_, p)| {
            !(spec.kind == FlowKind::Video && direct_exists && p.is_relay_through_device())
        })
        .min()
        .map(|(_, p)| p)
}

/// Whether `cand` beats the `active` path by the switch margin (one poll's verdict; the selector adds the "for a few
/// seconds").
///
/// The candidate must be allowed and viable, then any of: (a) delay lower by ≥ 20 % and ≥ 5 ms without adding more
/// than 1 point of loss; (b) loss lower by ≥ 2 points without adding more than 5 ms; (c) cheaper on battery and no
/// worse on delay or loss; (d) a video flow leaving a through-a-device path for a direct one (D8, no margin).
pub fn clearly_better(
    spec: &FlowSpec,
    cand: (PathKind, &PathStats),
    active: (PathKind, &PathStats),
) -> bool {
    let (cp, cs) = cand;
    let (ap, as_) = active;
    if !path_allowed(spec.kind, spec, cp) || !viable(spec.kind, cs) {
        return false;
    }
    if spec.kind == FlowKind::Video && ap.is_relay_through_device() && !cp.is_relay_through_device()
    {
        return true;
    }
    let Some(e_c) = effective_delay_us(cp, cs) else {
        return false;
    };
    // An active path without a delay measurement is as slow as it gets.
    let e_a = effective_delay_us(ap, as_).unwrap_or(u64::MAX);
    let (l_c, l_a) = (cs.loss_permille, as_.loss_permille);
    // e_a * 20 / 100 == e_a / 5 exactly, without overflow.
    let margin = SWITCH_MARGIN_MIN_US.max(e_a / (100 / SWITCH_MARGIN_PERCENT));
    let by_delay =
        e_c.saturating_add(margin) <= e_a && l_c <= l_a.saturating_add(LOSS_SLACK_PERMILLE);
    let by_loss = l_c.saturating_add(LOSS_MARGIN_PERMILLE) <= l_a
        && e_c <= e_a.saturating_add(SWITCH_MARGIN_MIN_US);
    let by_battery = battery_cost(cp) < battery_cost(ap) && e_c <= e_a && l_c <= l_a;
    by_delay || by_loss || by_battery
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::DeviceKey;

    const PC: DeviceKey = DeviceKey([1; 32]);
    const PHONE: DeviceKey = DeviceKey([2; 32]);
    const TV: DeviceKey = DeviceKey([3; 32]);

    fn spec(kind: FlowKind) -> FlowSpec {
        match kind {
            FlowKind::Video | FlowKind::Audio => FlowSpec {
                kind,
                source: PC,
                sink: TV,
            },
            FlowKind::Mic | FlowKind::Controller => FlowSpec {
                kind,
                source: PHONE,
                sink: PC,
            },
        }
    }

    /// Viable-looking stats: 10 replies, the given p95 (µs) and loss, a 20 Mbps burst.
    fn st(p95_us: u64, loss_permille: u16) -> PathStats {
        PathStats {
            replies: 10,
            p95_rtt_us: Some(p95_us),
            loss_permille,
            throughput_kbps: Some(20_000),
            ..PathStats::default()
        }
    }

    #[test]
    fn viable_needs_five_replies() {
        assert!(!viable(
            FlowKind::Audio,
            &PathStats {
                replies: 4,
                ..st(1_000, 0)
            }
        ));
        assert!(viable(
            FlowKind::Audio,
            &PathStats {
                replies: 5,
                ..st(1_000, 0)
            }
        ));
    }

    #[test]
    fn viable_loss_limit_is_200_permille() {
        assert!(viable(FlowKind::Audio, &st(1_000, 200)));
        assert!(!viable(FlowKind::Audio, &st(1_000, 201)));
    }

    #[test]
    fn video_needs_5_mbps_burst() {
        let with = |k| PathStats {
            throughput_kbps: k,
            ..st(1_000, 0)
        };
        assert!(!viable(FlowKind::Video, &with(None)));
        assert!(!viable(FlowKind::Video, &with(Some(4_999))));
        assert!(viable(FlowKind::Video, &with(Some(5_000))));
        assert!(viable(FlowKind::Audio, &with(None)));
    }

    #[test]
    fn via_device_costs_10ms() {
        assert_eq!(
            effective_delay_us(PathKind::ViaDevice(PHONE), &st(8_000, 0)),
            Some(18_000)
        );
        assert_eq!(
            effective_delay_us(PathKind::SameLan, &st(8_000, 0)),
            Some(8_000)
        );
        assert_eq!(
            effective_delay_us(PathKind::SameLan, &PathStats::default()),
            None
        );
    }

    #[test]
    fn delay_first_then_loss_then_battery() {
        let s = spec(FlowKind::Audio);
        let (a, b) = (st(12_000, 50), st(17_000, 0));
        assert_eq!(
            best(
                &s,
                [(PathKind::PcHotspot, &a), (PathKind::SameLan, &b)],
                |_| false
            ),
            Some(PathKind::PcHotspot)
        );
        let (a, b) = (st(11_000, 50), st(14_000, 0));
        assert_eq!(
            best(
                &s,
                [(PathKind::SameLan, &a), (PathKind::PcHotspot, &b)],
                |_| false
            ),
            Some(PathKind::PcHotspot)
        );
        let (a, b) = (st(11_000, 0), st(13_000, 0));
        assert_eq!(
            best(
                &s,
                [(PathKind::SameLan, &a), (PathKind::UsbCable, &b)],
                |_| false
            ),
            Some(PathKind::UsbCable)
        );
    }

    #[test]
    fn equal_scores_break_by_path_order() {
        let s = spec(FlowKind::Audio);
        let x = st(10_000, 0);
        assert_eq!(
            best(
                &s,
                [(PathKind::WifiDirect, &x), (PathKind::PcHotspot, &x)],
                |_| false
            ),
            Some(PathKind::PcHotspot)
        );
        // WifiDirect costs more battery; same battery: SameLan vs PcHotspot → SameLan (declared first).
        assert_eq!(
            best(
                &s,
                [(PathKind::PcHotspot, &x), (PathKind::SameLan, &x)],
                |_| false
            ),
            Some(PathKind::SameLan)
        );
    }

    #[test]
    fn skip_leaves_a_path_out() {
        let s = spec(FlowKind::Audio);
        let x = st(10_000, 0);
        let pick = best(
            &s,
            [(PathKind::UsbCable, &x), (PathKind::SameLan, &x)],
            |p| p == PathKind::UsbCable,
        );
        assert_eq!(pick, Some(PathKind::SameLan));
    }

    #[test]
    fn video_never_via_device_when_direct_viable() {
        let relay = PathKind::ViaDevice(PHONE);
        let (lan, via) = (st(30_000, 0), st(1_000, 0));
        let v = spec(FlowKind::Video);
        assert_eq!(
            best(&v, [(PathKind::SameLan, &lan), (relay, &via)], |_| false),
            Some(PathKind::SameLan)
        );
        let short = PathStats { replies: 4, ..lan };
        assert_eq!(
            best(&v, [(PathKind::SameLan, &short), (relay, &via)], |_| false),
            Some(relay)
        );
        let a = spec(FlowKind::Audio);
        assert_eq!(
            best(&a, [(PathKind::SameLan, &lan), (relay, &via)], |_| false),
            Some(relay)
        );
    }

    #[test]
    fn controller_ignores_via_device() {
        let c = spec(FlowKind::Controller);
        let x = st(1_000, 0);
        assert_eq!(best(&c, [(PathKind::ViaDevice(TV), &x)], |_| false), None);
    }

    fn better(kind: FlowKind, cand: (PathKind, PathStats), active: (PathKind, PathStats)) -> bool {
        clearly_better(&spec(kind), (cand.0, &cand.1), (active.0, &active.1))
    }

    #[test]
    fn margin_needs_20_percent_and_5ms() {
        let (c, a) = (PathKind::PcHotspot, PathKind::SameLan);
        assert!(!better(
            FlowKind::Audio,
            (c, st(32_001, 0)),
            (a, st(40_000, 0))
        ));
        assert!(better(
            FlowKind::Audio,
            (c, st(32_000, 0)),
            (a, st(40_000, 0))
        ));
        assert!(!better(
            FlowKind::Audio,
            (c, st(16_000, 0)),
            (a, st(20_000, 0))
        ));
        assert!(better(
            FlowKind::Audio,
            (c, st(15_000, 0)),
            (a, st(20_000, 0))
        ));
    }

    #[test]
    fn delay_switch_may_not_add_over_one_point_of_loss() {
        let (c, a) = (PathKind::PcHotspot, PathKind::SameLan);
        assert!(!better(
            FlowKind::Audio,
            (c, st(20_000, 11)),
            (a, st(40_000, 0))
        ));
        assert!(better(
            FlowKind::Audio,
            (c, st(20_000, 10)),
            (a, st(40_000, 0))
        ));
    }

    #[test]
    fn loss_switch_needs_two_points() {
        let (c, a) = (PathKind::PcHotspot, PathKind::SameLan);
        assert!(better(
            FlowKind::Audio,
            (c, st(25_000, 30)),
            (a, st(20_000, 50))
        ));
        assert!(!better(
            FlowKind::Audio,
            (c, st(25_000, 31)),
            (a, st(20_000, 50))
        ));
        assert!(!better(
            FlowKind::Audio,
            (c, st(25_001, 0)),
            (a, st(20_000, 50))
        ));
    }

    #[test]
    fn battery_switch_only_when_no_worse() {
        let (c, a) = (PathKind::UsbCable, PathKind::SameLan);
        assert!(better(
            FlowKind::Audio,
            (c, st(10_000, 0)),
            (a, st(10_000, 0))
        ));
        assert!(!better(
            FlowKind::Audio,
            (c, st(10_001, 0)),
            (a, st(10_000, 0))
        ));
        assert!(!better(
            FlowKind::Audio,
            (a, st(10_000, 0)),
            (c, st(10_000, 0))
        ));
    }

    #[test]
    fn video_leaves_relay_without_margin() {
        let relay = PathKind::ViaDevice(PHONE);
        // The relay's 2 ms p95 is 12 ms effective; the direct path is 1 µs slower, so only the video rule (d) can
        // pick it (at exactly 12 ms the battery rule (c) would pick it for audio too).
        assert!(better(
            FlowKind::Video,
            (PathKind::SameLan, st(12_001, 0)),
            (relay, st(2_000, 0))
        ));
        assert!(!better(
            FlowKind::Audio,
            (PathKind::SameLan, st(12_001, 0)),
            (relay, st(2_000, 0))
        ));
    }

    #[test]
    fn candidate_must_be_viable_and_allowed() {
        let a = (PathKind::SameLan, st(40_000, 0));
        let short = PathStats {
            replies: 4,
            ..st(1_000, 0)
        };
        assert!(!better(FlowKind::Audio, (PathKind::PcHotspot, short), a));
        assert!(!better(
            FlowKind::Controller,
            (PathKind::ViaDevice(TV), st(1_000, 0)),
            a
        ));
        // An active path with no delay measurement loses to any viable candidate.
        assert!(better(
            FlowKind::Audio,
            (PathKind::PcHotspot, st(1_000, 0)),
            (PathKind::SameLan, PathStats::default())
        ));
    }
}
