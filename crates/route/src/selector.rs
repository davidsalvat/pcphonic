//! One flow's path state machine (§18.3): probe the candidates, pick the best, watch the active path and fail over
//! the moment it dies.

use std::collections::BTreeMap;

use crate::flow::{Flow, PathKind, path_allowed};
use crate::measure::PathStats;
use crate::score::best;

/// The current candidates of the flow's pair and their measurements. A path not in the map is not a candidate:
/// removing a path (cable unplugged, hotspot stopped) is its absence.
pub type StatsMap = BTreeMap<PathKind, PathStats>;

/// While probing, every candidate is probed this often…
pub const PROBE_FAST_INTERVAL_US: u64 = 20_000;
/// …and the choice is made early once every candidate has this many replies (and a burst, for video)…
pub const PROBING_EARLY_REPLIES: u32 = 10;
/// …or this long after probing started, among the viable ones.
pub const PROBING_DECIDE_US: u64 = 500_000;
/// Nothing viable for this long (the TV is off): probe slowly…
pub const PROBING_FAST_FOR_US: u64 = 2_000_000;
/// …once a second.
pub const PROBE_STALLED_INTERVAL_US: u64 = 1_000_000;
/// Contract for the caller: the active path's round trip is fed from receiver reports at least this often.
pub const ACTIVE_FEED_INTERVAL_US: u64 = 50_000;
/// No reply on the active path for this long (5 missed reports): it is dead, fail over at once.
pub const ACTIVE_DEAD_US: u64 = 250_000;

/// Where the flow is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectorState {
    /// Measuring the candidates; `stalled` once nothing viable was found at a decision.
    Probing { since_us: u64, stalled: bool },
    /// Carried on `path` since `since_us`.
    Active { path: PathKind, since_us: u64 },
    /// Carried on both while `to` takes over from `from` (make-before-break).
    Switching {
        from: PathKind,
        to: PathKind,
        since_us: u64,
    },
}

/// Why the flow moved to a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchReason {
    Initial,
    Better,
    Failover,
}

/// What the caller must do for this flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectorOutput {
    /// Start sending the flow on this path.
    Carry(PathKind),
    /// Stop sending the flow on this path.
    Release(PathKind),
    /// The flow now runs on `to` alone.
    Switched {
        from: Option<PathKind>,
        to: PathKind,
        reason: SwitchReason,
    },
    /// No path can carry the flow now; probing goes on.
    Stalled,
}

/// One flow's path selection.
#[derive(Clone, Debug)]
pub struct PathSelector {
    flow: Flow,
    state: SelectorState,
    /// The initial path given to `new` still has to be announced.
    announce_initial: bool,
}

impl PathSelector {
    /// A selector for `flow`. With `initial = Some(p)` (warm links) the flow is active on `p` at once and the first
    /// `poll` emits `Carry(p)` and `Switched { None, p, Initial }`; with `None` it starts probing.
    pub fn new(flow: Flow, initial: Option<PathKind>, now_us: u64) -> Self {
        let state = match initial {
            Some(path) => SelectorState::Active {
                path,
                since_us: now_us,
            },
            None => SelectorState::Probing {
                since_us: now_us,
                stalled: false,
            },
        };
        Self {
            flow,
            state,
            announce_initial: initial.is_some(),
        }
    }

    /// The flow.
    pub fn flow(&self) -> &Flow {
        &self.flow
    }

    /// Where the flow is.
    pub fn state(&self) -> SelectorState {
        self.state
    }

    /// The paths this flow is sending on now.
    pub fn carried(&self) -> impl Iterator<Item = PathKind> {
        let (a, b) = match self.state {
            SelectorState::Probing { .. } => (None, None),
            SelectorState::Active { path, .. } => (Some(path), None),
            SelectorState::Switching { from, to, .. } => (Some(from), Some(to)),
        };
        a.into_iter().chain(b)
    }

    fn carries(&self, path: PathKind) -> bool {
        self.carried().any(|p| p == path)
    }

    /// How often this flow wants `path` probed, or `None` if it has no interest (the path cannot carry the flow, or
    /// the flow's own traffic measures it).
    pub fn probe_interval(&self, path: PathKind, now_us: u64) -> Option<u64> {
        let spec = &self.flow.spec;
        if !path_allowed(spec.kind, spec, path) || self.carries(path) {
            return None;
        }
        match self.state {
            SelectorState::Probing { since_us, .. } => {
                if now_us.saturating_sub(since_us) < PROBING_FAST_FOR_US {
                    Some(PROBE_FAST_INTERVAL_US)
                } else {
                    Some(PROBE_STALLED_INTERVAL_US)
                }
            }
            SelectorState::Active { .. } | SelectorState::Switching { .. } => None,
        }
    }

    /// Whether this flow wants a throughput burst on `path`: a video flow, on a path it does not carry, with no recent
    /// burst result.
    pub fn wants_burst(&self, path: PathKind, stats: &PathStats) -> bool {
        let spec = &self.flow.spec;
        spec.kind.min_kbps() > 0
            && path_allowed(spec.kind, spec, path)
            && !self.carries(path)
            && stats.throughput_kbps.is_none()
    }

    /// Reports the first arrival (video: the first complete intra-refreshed frame) on `path`.
    pub fn on_first_arrival(&mut self, _path: PathKind, _now_us: u64) {}

    /// Advances the state machine at `now_us` with the pair's current candidates, appending what the caller must do.
    pub fn poll(&mut self, now_us: u64, stats: &StatsMap, out: &mut Vec<SelectorOutput>) {
        if self.announce_initial {
            self.announce_initial = false;
            if let SelectorState::Active { path, .. } = self.state {
                out.push(SelectorOutput::Carry(path));
                out.push(SelectorOutput::Switched {
                    from: None,
                    to: path,
                    reason: SwitchReason::Initial,
                });
                return;
            }
        }
        match self.state {
            SelectorState::Probing { since_us, stalled } => {
                self.poll_probing(now_us, since_us, stalled, stats, out)
            }
            SelectorState::Active { path, since_us } => {
                if is_dead(path, since_us, now_us, stats) {
                    out.push(SelectorOutput::Release(path));
                    self.fail_over(Some(path), now_us, stats, out);
                }
            }
            SelectorState::Switching { .. } => {}
        }
    }

    fn poll_probing(
        &mut self,
        now_us: u64,
        since_us: u64,
        stalled: bool,
        stats: &StatsMap,
        out: &mut Vec<SelectorOutput>,
    ) {
        let spec = &self.flow.spec;
        let mut allowed = stats
            .iter()
            .filter(|(p, _)| path_allowed(spec.kind, spec, **p))
            .peekable();
        let ready = allowed.peek().is_some()
            && allowed.all(|(_, s)| {
                s.replies >= PROBING_EARLY_REPLIES
                    && (spec.kind.min_kbps() == 0 || s.throughput_kbps.is_some())
            });
        let deadline = now_us.saturating_sub(since_us) >= PROBING_DECIDE_US;
        if !ready && !deadline && !stalled {
            return;
        }
        match best(spec, stats.iter().map(|(p, s)| (*p, s)), |_| false) {
            Some(path) => {
                out.push(SelectorOutput::Carry(path));
                out.push(SelectorOutput::Switched {
                    from: None,
                    to: path,
                    reason: SwitchReason::Initial,
                });
                self.state = SelectorState::Active {
                    path,
                    since_us: now_us,
                };
            }
            None if deadline && !stalled => {
                out.push(SelectorOutput::Stalled);
                self.state = SelectorState::Probing {
                    since_us,
                    stalled: true,
                };
            }
            None => {}
        }
    }

    /// Moves the flow off `old` (already released) to the best other path, or stalls.
    fn fail_over(
        &mut self,
        old: Option<PathKind>,
        now_us: u64,
        stats: &StatsMap,
        out: &mut Vec<SelectorOutput>,
    ) {
        let spec = &self.flow.spec;
        match best(spec, stats.iter().map(|(p, s)| (*p, s)), |p| Some(p) == old) {
            Some(to) => {
                out.push(SelectorOutput::Carry(to));
                out.push(SelectorOutput::Switched {
                    from: old,
                    to,
                    reason: SwitchReason::Failover,
                });
                self.state = SelectorState::Active {
                    path: to,
                    since_us: now_us,
                };
            }
            None => {
                out.push(SelectorOutput::Stalled);
                self.state = SelectorState::Probing {
                    since_us: now_us,
                    stalled: true,
                };
            }
        }
    }
}

/// A carried path is dead when it left the candidates or nothing came back on it for [`ACTIVE_DEAD_US`] since it
/// started carrying (an old probe reply does not count against a path that has just taken over).
fn is_dead(path: PathKind, since_us: u64, now_us: u64, stats: &StatsMap) -> bool {
    match stats.get(&path) {
        None => true,
        Some(s) => {
            let seen = s.last_reply_us.map_or(since_us, |r| r.max(since_us));
            now_us.saturating_sub(seen) >= ACTIVE_DEAD_US
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::{DeviceKey, FlowId, FlowKind, FlowSpec};

    const PC: DeviceKey = DeviceKey([1; 32]);
    const PHONE: DeviceKey = DeviceKey([2; 32]);
    const TV: DeviceKey = DeviceKey([3; 32]);
    const A: PathKind = PathKind::SameLan;
    const B: PathKind = PathKind::PcHotspot;
    const C: PathKind = PathKind::WifiDirect;

    fn flow(kind: FlowKind) -> Flow {
        Flow {
            id: FlowId(0),
            spec: FlowSpec {
                kind,
                source: PC,
                sink: TV,
            },
        }
    }

    fn stats(
        replies: u32,
        p95_ms: u64,
        loss: u16,
        last_reply_us: u64,
        kbps: Option<u32>,
    ) -> PathStats {
        PathStats {
            replies,
            p95_rtt_us: Some(p95_ms * 1_000),
            loss_permille: loss,
            last_reply_us: Some(last_reply_us),
            throughput_kbps: kbps,
            ..PathStats::default()
        }
    }

    fn map(entries: &[(PathKind, PathStats)]) -> StatsMap {
        entries.iter().copied().collect()
    }

    fn poll(s: &mut PathSelector, now: u64, m: &StatsMap) -> Vec<SelectorOutput> {
        let mut out = Vec::new();
        s.poll(now, m, &mut out);
        out
    }

    fn initial(to: PathKind) -> Vec<SelectorOutput> {
        vec![
            SelectorOutput::Carry(to),
            SelectorOutput::Switched {
                from: None,
                to,
                reason: SwitchReason::Initial,
            },
        ]
    }

    fn failover(from: PathKind, to: PathKind) -> Vec<SelectorOutput> {
        vec![
            SelectorOutput::Release(from),
            SelectorOutput::Carry(to),
            SelectorOutput::Switched {
                from: Some(from),
                to,
                reason: SwitchReason::Failover,
            },
        ]
    }

    #[test]
    fn initial_path_is_carried_on_first_poll() {
        let mut s = PathSelector::new(flow(FlowKind::Audio), Some(A), 0);
        assert_eq!(
            poll(&mut s, 0, &map(&[(A, stats(10, 5, 0, 0, None))])),
            initial(A)
        );
        assert_eq!(
            s.state(),
            SelectorState::Active {
                path: A,
                since_us: 0
            }
        );
    }

    #[test]
    fn probing_asks_20ms_then_1s() {
        let s = PathSelector::new(flow(FlowKind::Audio), None, 0);
        assert_eq!(s.probe_interval(A, 1_999_999), Some(20_000));
        assert_eq!(s.probe_interval(A, 2_000_000), Some(1_000_000));
    }

    #[test]
    fn decides_early_when_every_candidate_has_ten_replies() {
        let mut s = PathSelector::new(flow(FlowKind::Audio), None, 0);
        let m = map(&[
            (A, stats(10, 20, 0, 0, None)),
            (B, stats(10, 5, 0, 0, None)),
        ]);
        assert_eq!(poll(&mut s, 200_000, &m), initial(B));
        assert_eq!(
            s.state(),
            SelectorState::Active {
                path: B,
                since_us: 200_000
            }
        );
    }

    #[test]
    fn waits_until_500ms_when_a_candidate_is_short() {
        let mut s = PathSelector::new(flow(FlowKind::Audio), None, 0);
        let m = map(&[(A, stats(10, 20, 0, 0, None)), (B, stats(3, 5, 0, 0, None))]);
        assert_eq!(poll(&mut s, 499_999, &m), vec![]);
        assert!(matches!(s.state(), SelectorState::Probing { .. }));
        assert_eq!(poll(&mut s, 500_000, &m), initial(A));
    }

    #[test]
    fn video_probing_waits_for_a_burst() {
        let mut s = PathSelector::new(flow(FlowKind::Video), None, 0);
        let st = stats(10, 5, 0, 0, None);
        let m = map(&[(A, st)]);
        assert_eq!(poll(&mut s, 200_000, &m), vec![]);
        assert!(s.wants_burst(A, &st));
        assert!(!s.wants_burst(A, &stats(10, 5, 0, 0, Some(20_000))));
    }

    #[test]
    fn no_viable_path_stalls_once_then_recovers() {
        let mut s = PathSelector::new(flow(FlowKind::Audio), None, 0);
        let bad = map(&[(A, stats(2, 5, 0, 0, None))]);
        assert_eq!(poll(&mut s, 500_000, &bad), vec![SelectorOutput::Stalled]);
        assert_eq!(poll(&mut s, 600_000, &bad), vec![]);
        assert_eq!(poll(&mut s, 700_000, &map(&[])), vec![]);
        let good = map(&[(A, stats(5, 5, 0, 0, None))]);
        assert_eq!(poll(&mut s, 900_000, &good), initial(A));
    }

    #[test]
    fn no_candidates_at_500ms_stalls() {
        let mut s = PathSelector::new(flow(FlowKind::Audio), None, 0);
        assert_eq!(
            poll(&mut s, 500_000, &map(&[])),
            vec![SelectorOutput::Stalled]
        );
    }

    fn active_on_a() -> PathSelector {
        let mut s = PathSelector::new(flow(FlowKind::Audio), Some(A), 0);
        poll(&mut s, 0, &map(&[(A, stats(10, 5, 0, 0, None))]));
        s
    }

    #[test]
    fn active_dead_after_250ms_fails_over() {
        let mut s = active_on_a();
        let m = map(&[
            (A, stats(10, 5, 0, 1_000_000, None)),
            (B, stats(10, 20, 0, 1_200_000, None)),
        ]);
        assert_eq!(poll(&mut s, 1_249_999, &m), vec![]);
        assert_eq!(poll(&mut s, 1_250_000, &m), failover(A, B));
        assert_eq!(
            s.state(),
            SelectorState::Active {
                path: B,
                since_us: 1_250_000
            }
        );
    }

    #[test]
    fn fresh_active_is_not_dead_from_old_probe_age() {
        let mut s = active_on_a();
        let m = map(&[
            (A, stats(10, 5, 0, 1_000_000, None)),
            (B, stats(10, 20, 0, 1_050_000, None)),
        ]);
        assert_eq!(poll(&mut s, 1_250_000, &m), failover(A, B));
        let b_only = map(&[(B, stats(10, 20, 0, 1_050_000, None))]);
        assert_eq!(poll(&mut s, 1_250_000 + 249_999, &b_only), vec![]);
        assert_eq!(
            s.state(),
            SelectorState::Active {
                path: B,
                since_us: 1_250_000
            }
        );
    }

    #[test]
    fn active_removed_from_candidates_fails_over_at_once() {
        let mut s = active_on_a();
        let m = map(&[(B, stats(10, 20, 0, 0, None))]);
        assert_eq!(poll(&mut s, 10_000, &m), failover(A, B));
    }

    #[test]
    fn failover_with_nothing_viable_stalls() {
        let mut s = active_on_a();
        let m = map(&[(B, stats(2, 20, 0, 0, None))]);
        assert_eq!(
            poll(&mut s, 10_000, &m),
            vec![SelectorOutput::Release(A), SelectorOutput::Stalled]
        );
        assert_eq!(
            s.state(),
            SelectorState::Probing {
                since_us: 10_000,
                stalled: true
            }
        );
        assert_eq!(s.carried().count(), 0);
    }

    #[test]
    fn failover_keeps_video_off_relay() {
        let mut s = PathSelector::new(flow(FlowKind::Video), Some(C), 0);
        let k = Some(20_000);
        let relay = PathKind::ViaDevice(PHONE);
        let m = map(&[(relay, stats(10, 1, 0, 0, k)), (A, stats(10, 40, 0, 0, k))]);
        poll(&mut s, 0, &m);
        let out = poll(&mut s, 0, &m);
        assert_eq!(out, failover(C, A));
    }

    #[test]
    fn clock_backwards_does_not_panic() {
        let mut s = active_on_a();
        let m = map(&[
            (A, stats(10, 5, 0, 1_000_000, None)),
            (B, stats(10, 20, 0, 0, None)),
        ]);
        assert_eq!(poll(&mut s, 1_000_000, &m), vec![]);
        assert_eq!(poll(&mut s, 0, &m), vec![]);
        assert_eq!(
            s.state(),
            SelectorState::Active {
                path: A,
                since_us: 0
            }
        );
    }

    #[test]
    fn controller_never_probes_or_bursts_through_a_device() {
        let c = Flow {
            id: FlowId(1),
            spec: FlowSpec {
                kind: FlowKind::Controller,
                source: PHONE,
                sink: PC,
            },
        };
        let s = PathSelector::new(c, None, 0);
        assert_eq!(s.probe_interval(PathKind::ViaDevice(TV), 0), None);
        assert!(!s.wants_burst(A, &PathStats::default()));
    }
}
