//! One flow's path state machine (§18.3): probe the candidates, pick the best, watch the active path and fail over
//! the moment it dies.

use std::collections::BTreeMap;

use crate::flow::{Flow, PathKind, path_allowed};
use crate::measure::PathStats;
use crate::score::{best, clearly_better};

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
/// While a path is active, every other candidate is re-probed this often (4 tiny probes a second, §18.3 "re-probed at a
/// low rate").
pub const PROBE_SLOW_INTERVAL_US: u64 = 250_000;
/// A better path must stay clearly better at every poll for this long before a switch starts (§18.3 "for a few
/// seconds").
pub const SUSTAIN_US: u64 = 3_000_000;
/// After any switch completes, no quality switch starts for this long: the hysteresis window against flapping.
pub const MIN_DWELL_US: u64 = 10_000_000;
/// No first arrival on the new path within this long: the switch is aborted.
pub const SWITCH_TIMEOUT_US: u64 = 1_000_000;
/// A path whose switch was aborted is not a quality candidate for this long (it is still measured).
pub const FAILED_SWITCH_BACKOFF_US: u64 = 30_000_000;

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
    /// When the last switch (initial, better or failover) completed.
    last_switch_done_us: u64,
    /// The candidate clearly better than the active path, and since when it has been at every poll.
    better: Option<(PathKind, u64)>,
    /// Paths whose switch was aborted, and until when they are not quality candidates (at most one entry per path).
    backoff: Vec<(PathKind, u64)>,
    /// The `since_us` of the active path a switch started from, restored if the switch is aborted.
    from_since_us: u64,
    /// The first arrival on the new path of the current switch was reported.
    arrived: bool,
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
            last_switch_done_us: now_us,
            better: None,
            backoff: Vec::new(),
            from_since_us: now_us,
            arrived: false,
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
            SelectorState::Active { .. } | SelectorState::Switching { .. } => {
                Some(PROBE_SLOW_INTERVAL_US)
            }
        }
    }

    /// Whether this flow needs burst results on `path` at all: a video flow, on an allowed path it does not carry. The
    /// router refreshes these every `BURST_PERIOD_US`, so a result (valid for two periods) never expires while the
    /// path is an alternative.
    pub fn burst_candidate(&self, path: PathKind) -> bool {
        let spec = &self.flow.spec;
        spec.kind.min_kbps() > 0 && path_allowed(spec.kind, spec, path) && !self.carries(path)
    }

    /// Whether this flow wants a throughput burst on `path` now: a burst candidate with no recent burst result.
    pub fn wants_burst(&self, path: PathKind, stats: &PathStats) -> bool {
        self.burst_candidate(path) && stats.throughput_kbps.is_none()
    }

    /// Reports the first arrival on `path`: for video the first complete intra-refreshed frame decoded from it (§18.3),
    /// for other kinds the first packet. During a switch to `path`, the next `poll` completes the switch and releases
    /// the old path; any other report is ignored.
    pub fn on_first_arrival(&mut self, path: PathKind, _now_us: u64) {
        if let SelectorState::Switching { to, .. } = self.state
            && to == path
        {
            self.arrived = true;
        }
    }

    fn backed_off(&self, path: PathKind, now_us: u64) -> bool {
        self.backoff
            .iter()
            .any(|&(p, until)| p == path && now_us < until)
    }

    /// Advances the state machine at `now_us` with the pair's current candidates, appending what the caller must do.
    pub fn poll(&mut self, now_us: u64, stats: &StatsMap, out: &mut Vec<SelectorOutput>) {
        if self.announce_initial {
            self.announce_initial = false;
            if let SelectorState::Active { path, .. } = self.state {
                // The initial path left the candidates before it was ever carried: probe instead, never `Carry` it.
                if !stats.contains_key(&path) {
                    self.state = SelectorState::Probing {
                        since_us: now_us,
                        stalled: false,
                    };
                    return self.poll(now_us, stats, out);
                }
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
                } else {
                    self.poll_quality(now_us, path, since_us, stats, out);
                }
            }
            SelectorState::Switching { from, to, since_us } => {
                self.poll_switching(now_us, from, to, since_us, stats, out)
            }
        }
    }

    /// Hysteresis: a quality switch starts only when one candidate has been clearly better at every poll for
    /// [`SUSTAIN_US`] and the last switch completed at least [`MIN_DWELL_US`] ago.
    fn poll_quality(
        &mut self,
        now_us: u64,
        path: PathKind,
        since_us: u64,
        stats: &StatsMap,
        out: &mut Vec<SelectorOutput>,
    ) {
        self.backoff.retain(|&(_, until)| now_us < until);
        let spec = &self.flow.spec;
        let cand = stats.get(&path).and_then(|active| {
            best(
                spec,
                stats
                    .iter()
                    .filter(|&(p, s)| *p != path && clearly_better(spec, (*p, s), (path, active)))
                    .map(|(p, s)| (*p, s)),
                |p| self.backed_off(p, now_us),
            )
        });
        self.better = match (cand, self.better) {
            (Some(c), Some((b, since))) if b == c => Some((b, since)),
            (Some(c), _) => Some((c, now_us)),
            (None, _) => None,
        };
        if let Some((to, better_since)) = self.better
            && now_us.saturating_sub(better_since) >= SUSTAIN_US
            && now_us.saturating_sub(self.last_switch_done_us) >= MIN_DWELL_US
        {
            out.push(SelectorOutput::Carry(to));
            self.better = None;
            self.arrived = false;
            self.from_since_us = since_us;
            self.state = SelectorState::Switching {
                from: path,
                to,
                since_us: now_us,
            };
        }
    }

    /// Make-before-break: both paths carry the flow until the first arrival on the new one; then the old one is
    /// released. The switch is aborted if the new path leaves or stays silent for [`SWITCH_TIMEOUT_US`]; if the old
    /// path dies meanwhile, the new one takes over at once.
    fn poll_switching(
        &mut self,
        now_us: u64,
        from: PathKind,
        to: PathKind,
        since_us: u64,
        stats: &StatsMap,
        out: &mut Vec<SelectorOutput>,
    ) {
        let from_dead = is_dead(from, self.from_since_us, now_us, stats);
        let to_gone = !stats.contains_key(&to);
        if from_dead && is_dead(to, since_us, now_us, stats) {
            out.push(SelectorOutput::Release(from));
            out.push(SelectorOutput::Release(to));
            out.push(SelectorOutput::Stalled);
            self.state = SelectorState::Probing {
                since_us: now_us,
                stalled: true,
            };
        } else if to_gone
            || (!self.arrived && !from_dead && now_us.saturating_sub(since_us) >= SWITCH_TIMEOUT_US)
        {
            out.push(SelectorOutput::Release(to));
            self.backoff.retain(|&(p, _)| p != to);
            self.backoff
                .push((to, now_us.saturating_add(FAILED_SWITCH_BACKOFF_US)));
            // `from` is alive here: both dead was handled above, and a timeout with `from` dead completes on `to`.
            self.state = SelectorState::Active {
                path: from,
                since_us: self.from_since_us,
            };
        } else if self.arrived || from_dead {
            let reason = if self.arrived {
                SwitchReason::Better
            } else {
                SwitchReason::Failover
            };
            out.push(SelectorOutput::Release(from));
            out.push(SelectorOutput::Switched {
                from: Some(from),
                to,
                reason,
            });
            self.state = SelectorState::Active {
                path: to,
                since_us: now_us,
            };
            self.last_switch_done_us = now_us;
        }
        self.arrived &= matches!(self.state, SelectorState::Switching { .. });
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
        // After a stall, only a path that answered since counts: the one that just died still has old replies in its
        // window and would otherwise be picked again, die again 250 ms later and stall again.
        let answered_since = |p: PathKind| {
            stats
                .get(&p)
                .and_then(|s| s.last_reply_us)
                .is_some_and(|r| r >= since_us)
        };
        match best(spec, stats.iter().map(|(p, s)| (*p, s)), |p| {
            stalled && !answered_since(p)
        }) {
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
                self.last_switch_done_us = now_us;
                self.better = None;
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
                self.last_switch_done_us = now_us;
                self.better = None;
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
        let mut with_c = m.clone();
        with_c.insert(C, stats(10, 5, 0, 0, k));
        assert_eq!(poll(&mut s, 0, &with_c), initial(C));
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

    // --- Re-probing, hysteresis and make-before-break ---

    const T0: u64 = 10_000_000;

    /// A and B both alive at `now` with the given p95 (ms).
    fn ab(now: u64, a_ms: u64, b_ms: u64) -> StatsMap {
        map(&[
            (A, stats(10, a_ms, 0, now, None)),
            (B, stats(10, b_ms, 0, now, None)),
        ])
    }

    /// Active on A from 0 (40 ms), B clearly better (10 ms) from `T0`, switch started at `T0 + 3 s`.
    fn switching_a_to_b() -> (PathSelector, u64) {
        let mut s = active_on_a();
        assert_eq!(poll(&mut s, T0, &ab(T0, 40, 10)), vec![]);
        let start = T0 + SUSTAIN_US;
        assert_eq!(
            poll(&mut s, start, &ab(start, 40, 10)),
            vec![SelectorOutput::Carry(B)]
        );
        (s, start)
    }

    #[test]
    fn alternatives_reprobed_every_250ms() {
        let s = active_on_a();
        assert_eq!(s.probe_interval(A, 1_000), None);
        assert_eq!(s.probe_interval(B, 1_000), Some(250_000));
    }

    #[test]
    fn switches_only_after_3s_clearly_better() {
        let mut s = active_on_a();
        assert_eq!(poll(&mut s, T0, &ab(T0, 40, 10)), vec![]);
        let t = T0 + 2_999_999;
        assert_eq!(poll(&mut s, t, &ab(t, 40, 10)), vec![]);
        let t = T0 + 3_000_000;
        assert_eq!(
            poll(&mut s, t, &ab(t, 40, 10)),
            vec![SelectorOutput::Carry(B)]
        );
        assert_eq!(
            s.state(),
            SelectorState::Switching {
                from: A,
                to: B,
                since_us: t
            }
        );
    }

    #[test]
    fn sustain_restarts_when_candidate_dips() {
        let mut s = active_on_a();
        assert_eq!(poll(&mut s, T0, &ab(T0, 40, 10)), vec![]);
        let t = T0 + 1_000_000;
        assert_eq!(poll(&mut s, t, &ab(t, 40, 40)), vec![]);
        let t = T0 + 1_500_000;
        assert_eq!(poll(&mut s, t, &ab(t, 40, 10)), vec![]);
        let t = T0 + 3_000_000;
        assert_eq!(poll(&mut s, t, &ab(t, 40, 10)), vec![]);
        let t = T0 + 4_500_000;
        assert_eq!(
            poll(&mut s, t, &ab(t, 40, 10)),
            vec![SelectorOutput::Carry(B)]
        );
    }

    #[test]
    fn no_better_switch_within_10s_of_last_switch() {
        let mut s = active_on_a();
        assert_eq!(poll(&mut s, 1, &ab(1, 40, 10)), vec![]);
        let t = 9_999_999;
        assert_eq!(poll(&mut s, t, &ab(t, 40, 10)), vec![]);
        let t = 10_000_000;
        assert_eq!(
            poll(&mut s, t, &ab(t, 40, 10)),
            vec![SelectorOutput::Carry(B)]
        );
    }

    #[test]
    fn make_before_break_keeps_old_until_first_arrival() {
        let (mut s, start) = switching_a_to_b();
        assert_eq!(s.carried().collect::<Vec<_>>(), vec![A, B]);
        assert_eq!(s.probe_interval(B, start), None);
        let t = start + 20_000;
        assert_eq!(poll(&mut s, t, &ab(t, 40, 10)), vec![]);
        s.on_first_arrival(B, t);
        let t = t + 10_000;
        assert_eq!(
            poll(&mut s, t, &ab(t, 40, 10)),
            vec![
                SelectorOutput::Release(A),
                SelectorOutput::Switched {
                    from: Some(A),
                    to: B,
                    reason: SwitchReason::Better
                },
            ]
        );
        assert_eq!(s.carried().collect::<Vec<_>>(), vec![B]);
        assert_eq!(
            s.state(),
            SelectorState::Active {
                path: B,
                since_us: t
            }
        );
    }

    #[test]
    fn arrival_on_wrong_path_is_ignored() {
        let (mut s, start) = switching_a_to_b();
        s.on_first_arrival(C, start);
        s.on_first_arrival(A, start);
        let t = start + 10_000;
        assert_eq!(poll(&mut s, t, &ab(t, 40, 10)), vec![]);
        assert!(matches!(s.state(), SelectorState::Switching { .. }));
    }

    #[test]
    fn switch_times_out_after_1s_and_backs_off_30s() {
        let (mut s, start) = switching_a_to_b();
        let t = start + 999_999;
        assert_eq!(poll(&mut s, t, &ab(t, 40, 10)), vec![]);
        let t = start + 1_000_000;
        assert_eq!(
            poll(&mut s, t, &ab(t, 40, 10)),
            vec![SelectorOutput::Release(B)]
        );
        assert_eq!(
            s.state(),
            SelectorState::Active {
                path: A,
                since_us: 0
            }
        );
        let mut next_carry = None;
        let mut t = t;
        while t < start + 40_000_000 {
            t += 100_000;
            let out = poll(&mut s, t, &ab(t, 40, 10));
            if out.contains(&SelectorOutput::Carry(B)) {
                next_carry = Some(t);
                break;
            }
            assert_eq!(out, vec![]);
        }
        assert!(
            next_carry.is_some_and(|c| c >= start + 31_000_000),
            "{next_carry:?}"
        );
    }

    #[test]
    fn to_path_removed_aborts_switch() {
        let (mut s, start) = switching_a_to_b();
        let t = start + 10_000;
        let a_only = map(&[(A, stats(10, 40, 0, t, None))]);
        assert_eq!(poll(&mut s, t, &a_only), vec![SelectorOutput::Release(B)]);
        assert_eq!(
            s.state(),
            SelectorState::Active {
                path: A,
                since_us: 0
            }
        );
        s.on_first_arrival(B, t);
        assert_eq!(poll(&mut s, t + 1, &a_only), vec![]);
    }

    #[test]
    fn old_path_dying_mid_switch_completes_on_new() {
        let (mut s, start) = switching_a_to_b();
        let t = start + 10_000;
        let b_only = map(&[(B, stats(10, 10, 0, t, None))]);
        assert_eq!(
            poll(&mut s, t, &b_only),
            vec![
                SelectorOutput::Release(A),
                SelectorOutput::Switched {
                    from: Some(A),
                    to: B,
                    reason: SwitchReason::Failover
                },
            ]
        );
        assert_eq!(
            s.state(),
            SelectorState::Active {
                path: B,
                since_us: t
            }
        );
    }

    #[test]
    fn both_paths_dead_mid_switch_stalls() {
        let (mut s, start) = switching_a_to_b();
        let t = start + 10_000;
        assert_eq!(
            poll(&mut s, t, &map(&[])),
            vec![
                SelectorOutput::Release(A),
                SelectorOutput::Release(B),
                SelectorOutput::Stalled
            ]
        );
        assert_eq!(
            s.state(),
            SelectorState::Probing {
                since_us: t,
                stalled: true
            }
        );
        assert_eq!(poll(&mut s, t + 1, &map(&[])), vec![]);
        let c = map(&[(C, stats(10, 10, 0, t, None))]);
        assert_eq!(poll(&mut s, t + 2, &c), initial(C));
    }

    #[test]
    fn both_paths_silent_mid_switch_stalls() {
        let (mut s, start) = switching_a_to_b();
        // Neither path has replied since the switch started: both dead 250 ms later.
        let silent = ab(start - ACTIVE_DEAD_US, 40, 10);
        let t = start + ACTIVE_DEAD_US;
        assert_eq!(
            poll(&mut s, t, &silent),
            vec![
                SelectorOutput::Release(A),
                SelectorOutput::Release(B),
                SelectorOutput::Stalled
            ]
        );
    }

    #[test]
    fn video_relay_active_moves_to_direct_after_sustain() {
        let relay = PathKind::ViaDevice(PHONE);
        let k = Some(20_000);
        let m = |now| {
            map(&[
                (relay, stats(10, 2, 0, now, k)),
                (A, stats(10, 12, 0, now, k)),
            ])
        };
        let mut s = PathSelector::new(flow(FlowKind::Video), Some(relay), 0);
        poll(&mut s, 0, &m(0));
        assert_eq!(poll(&mut s, T0, &m(T0)), vec![]);
        assert!(s.wants_burst(A, &PathStats::default()));
        assert!(!s.wants_burst(relay, &PathStats::default()));
        let t = T0 + SUSTAIN_US;
        assert_eq!(poll(&mut s, t, &m(t)), vec![SelectorOutput::Carry(A)]);
    }

    #[test]
    fn stall_does_not_retry_the_dead_path() {
        let mut s = PathSelector::new(flow(FlowKind::Audio), Some(A), 0);
        let old = map(&[(A, stats(50, 5, 0, 0, None))]);
        let mut stalls = 0;
        for t in (0..=2_000_000).step_by(10_000) {
            let out = poll(&mut s, t, &old);
            assert!(
                !out.contains(&SelectorOutput::Carry(A)) || t == 0,
                "{t}: {out:?}"
            );
            stalls += out
                .iter()
                .filter(|o| **o == SelectorOutput::Stalled)
                .count();
        }
        assert_eq!(stalls, 1);
        let back = map(&[(A, stats(50, 5, 0, 2_100_000, None))]);
        assert_eq!(poll(&mut s, 2_100_000, &back), initial(A));
    }

    #[test]
    fn initial_path_gone_before_first_poll_is_never_carried() {
        let mut s = PathSelector::new(flow(FlowKind::Audio), Some(A), 0);
        let m = map(&[(B, stats(10, 5, 0, 0, None))]);
        assert_eq!(poll(&mut s, 10_000, &m), initial(B));
    }
}
