//! The home's link book and every flow's selector: shared per-pair path meters, the probe and burst schedule, and
//! the flow lifecycle as devices come, go or move their gamepad (§18.1, §18.3).

use std::collections::BTreeMap;

use crate::flow::{
    Device, DeviceKey, Flow, FlowId, FlowKind, FlowSpec, PairKey, PathKind, RouteError,
};
use crate::measure::{BurstSample, PathMeter, ProbeSample};
use crate::score::best;
use crate::selector::{PathSelector, SelectorOutput, SelectorState, StatsMap};

/// Most devices in a home.
pub const MAX_DEVICES: usize = 16;
/// Most candidate paths for one device pair (bounds a peer advertising many relays).
pub const MAX_PATHS_PER_PAIR: usize = 8;
/// Most flows open at once.
pub const MAX_FLOWS: usize = 32;
/// Size of a throughput burst: 1 Mbit, 50 ms at 20 Mbps, cheap enough to repeat.
pub const BURST_BYTES: u64 = 125_000;
/// Alternatives of a video flow get a burst at most this often.
pub const BURST_PERIOD_US: u64 = 30_000_000;

/// Why a flow was closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    /// The caller closed it.
    Requested,
    /// Its source or sink left the home.
    DeviceGone,
    /// The gamepad left the device a controller flow came from.
    GamepadGone,
}

/// What the caller must do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouterOutput {
    /// Send one small probe on this path of the pair and report it with [`Router::on_probe`].
    Probe { pair: PairKey, path: PathKind },
    /// Send a [`BURST_BYTES`] burst on this path and report it with [`Router::on_burst`].
    Burst { pair: PairKey, path: PathKind },
    /// What a flow's selector decided.
    Flow { id: FlowId, out: SelectorOutput },
    /// The flow is closed; everything it carried was released just before.
    Closed { id: FlowId, reason: CloseReason },
}

#[derive(Clone, Debug, Default)]
struct PathEntry {
    meter: PathMeter,
    last_probe_us: Option<u64>,
    last_burst_us: Option<u64>,
}

/// Routes every flow of a session over the best path of its device pair.
#[derive(Clone, Debug, Default)]
pub struct Router {
    devices: Vec<Device>,
    pairs: BTreeMap<PairKey, BTreeMap<PathKind, PathEntry>>,
    flows: BTreeMap<FlowId, PathSelector>,
    next_id: u32,
}

impl Router {
    /// A router with no devices, paths or flows.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the home's devices. A device that left closes every flow touching it (`DeviceGone`) and loses its
    /// pairs and every path through it; a controller flow whose source no longer has a gamepad closes
    /// (`GamepadGone`). Each close releases what the flow carried first. More than [`MAX_DEVICES`] changes nothing.
    pub fn set_devices(
        &mut self,
        devices: &[Device],
        out: &mut Vec<RouterOutput>,
    ) -> Result<(), RouteError> {
        let mut new: Vec<Device> = Vec::with_capacity(devices.len().min(MAX_DEVICES));
        for d in devices {
            if !new.iter().any(|n| n.key == d.key) {
                if new.len() == MAX_DEVICES {
                    return Err(RouteError::TooManyDevices);
                }
                new.push(*d);
            }
        }
        let present = |k: DeviceKey| new.iter().any(|d| d.key == k);
        let has_gamepad = |k: DeviceKey| new.iter().any(|d| d.key == k && d.gamepad);
        let mut closing: Vec<(FlowId, CloseReason)> = Vec::new();
        for (id, sel) in &self.flows {
            let spec = sel.flow().spec;
            if !present(spec.source) || !present(spec.sink) {
                closing.push((*id, CloseReason::DeviceGone));
            } else if spec.kind == FlowKind::Controller && !has_gamepad(spec.source) {
                closing.push((*id, CloseReason::GamepadGone));
            }
        }
        for (id, reason) in closing {
            self.close(id, reason, out);
        }
        self.pairs
            .retain(|pair, _| present(pair.lo()) && present(pair.hi()));
        for paths in self.pairs.values_mut() {
            paths.retain(|p, _| match p {
                PathKind::ViaDevice(r) => present(*r),
                _ => true,
            });
        }
        self.devices = new;
        Ok(())
    }

    /// Replaces the candidate paths between `a` and `b`. Paths still listed keep their measurements; others lose them.
    /// A relay must be a third device of the home (`BadRelay`) and at most [`MAX_PATHS_PER_PAIR`] distinct paths are
    /// accepted (`TooManyPaths`); a refused call changes nothing.
    pub fn set_paths(
        &mut self,
        a: DeviceKey,
        b: DeviceKey,
        paths: &[PathKind],
    ) -> Result<(), RouteError> {
        if !self.present(a) || !self.present(b) {
            return Err(RouteError::UnknownDevice);
        }
        let pair = PairKey::new(a, b)?;
        let mut wanted: Vec<PathKind> = Vec::new();
        for &p in paths {
            if let PathKind::ViaDevice(r) = p
                && (pair.contains(r) || !self.present(r))
            {
                return Err(RouteError::BadRelay);
            }
            if !wanted.contains(&p) {
                if wanted.len() == MAX_PATHS_PER_PAIR {
                    return Err(RouteError::TooManyPaths);
                }
                wanted.push(p);
            }
        }
        let entries = self.pairs.entry(pair).or_default();
        entries.retain(|p, _| wanted.contains(p));
        for p in wanted {
            entries.entry(p).or_default();
        }
        Ok(())
    }

    /// The candidate paths of a pair, in [`PathKind`] order.
    pub fn paths(&self, pair: PairKey) -> impl Iterator<Item = PathKind> + '_ {
        self.pairs
            .get(&pair)
            .into_iter()
            .flat_map(|m| m.keys().copied())
    }

    /// Opens a flow. Its initial path is the best one the pair's current measurements show (warm links start
    /// active); with none the flow starts probing.
    pub fn open_flow(
        &mut self,
        spec: FlowSpec,
        now_us: u64,
    ) -> Result<(FlowId, Option<PathKind>), RouteError> {
        spec.validate(&self.devices)?;
        if self.flows.len() >= MAX_FLOWS {
            return Err(RouteError::TooManyFlows);
        }
        let next = self
            .next_id
            .checked_add(1)
            .ok_or(RouteError::TooManyFlows)?;
        let id = FlowId(self.next_id);
        self.next_id = next;
        let flow = Flow { id, spec };
        let stats = self.stats_of(flow.pair(), now_us);
        let initial = best(&spec, stats.iter().map(|(p, s)| (*p, s)), |_| false);
        self.flows
            .insert(id, PathSelector::new(flow, initial, now_us));
        Ok((id, initial))
    }

    /// Closes a flow, releasing what it carried.
    pub fn close_flow(
        &mut self,
        id: FlowId,
        out: &mut Vec<RouterOutput>,
    ) -> Result<(), RouteError> {
        if !self.flows.contains_key(&id) {
            return Err(RouteError::UnknownFlow);
        }
        self.close(id, CloseReason::Requested, out);
        Ok(())
    }

    /// Reports a probe result (also the active path's round trips taken from receiver reports). Unknown pairs or
    /// paths are ignored.
    pub fn on_probe(&mut self, pair: PairKey, path: PathKind, s: ProbeSample) {
        if let Some(e) = self.entry(pair, path) {
            e.meter.push_probe(s);
        }
    }

    /// Reports a burst result. Unknown pairs or paths are ignored.
    pub fn on_burst(&mut self, pair: PairKey, path: PathKind, b: BurstSample) {
        if let Some(e) = self.entry(pair, path) {
            e.meter.push_burst(b);
        }
    }

    /// Reports the first arrival on `path` for a flow (see [`PathSelector::on_first_arrival`]).
    pub fn on_first_arrival(&mut self, id: FlowId, path: PathKind, now_us: u64) {
        if let Some(sel) = self.flows.get_mut(&id) {
            sel.on_first_arrival(path, now_us);
        }
    }

    /// Advances every flow and the probe and burst schedule. Output order: flows by id, then pairs and paths in
    /// `Ord` order (a path's probe before its burst).
    pub fn poll(&mut self, now_us: u64, out: &mut Vec<RouterOutput>) {
        let stats: BTreeMap<PairKey, StatsMap> = self
            .pairs
            .keys()
            .map(|pair| (*pair, self.stats_of(*pair, now_us)))
            .collect();
        let empty = StatsMap::new();
        let mut flow_out = Vec::new();
        for (id, sel) in &mut self.flows {
            sel.poll(
                now_us,
                stats.get(&sel.flow().pair()).unwrap_or(&empty),
                &mut flow_out,
            );
            out.extend(
                flow_out
                    .drain(..)
                    .map(|o| RouterOutput::Flow { id: *id, out: o }),
            );
        }
        for (pair, paths) in &mut self.pairs {
            let flows: Vec<&PathSelector> = self
                .flows
                .values()
                .filter(|s| s.flow().pair() == *pair)
                .collect();
            for (path, entry) in paths.iter_mut() {
                let path = *path;
                let carried = flows.iter().any(|f| f.carried().any(|c| c == path));
                let interval = if carried {
                    None
                } else {
                    flows
                        .iter()
                        .filter_map(|f| f.probe_interval(path, now_us))
                        .min()
                };
                if let Some(iv) = interval
                    && entry
                        .last_probe_us
                        .is_none_or(|l| now_us.saturating_sub(l) >= iv)
                {
                    out.push(RouterOutput::Probe { pair: *pair, path });
                    entry.last_probe_us = Some(now_us);
                }
                // Refreshed every period while some video flow may need the path, not only once the last result
                // expired: a result is valid for two periods, so an alternative never turns non-viable for lack of one.
                let video_flows = flows
                    .iter()
                    .filter(|f| f.flow().spec.kind == FlowKind::Video);
                let carries_video = video_flows.clone().any(|f| f.carried().any(|c| c == path));
                let wanted = video_flows.clone().any(|f| f.burst_candidate(path));
                if !carries_video
                    && wanted
                    && entry
                        .last_burst_us
                        .is_none_or(|l| now_us.saturating_sub(l) >= BURST_PERIOD_US)
                {
                    out.push(RouterOutput::Burst { pair: *pair, path });
                    entry.last_burst_us = Some(now_us);
                }
            }
        }
    }

    /// The open flows, by id.
    pub fn flows(&self) -> impl Iterator<Item = &Flow> {
        self.flows.values().map(PathSelector::flow)
    }

    /// Where a flow is, if it is open.
    pub fn state(&self, id: FlowId) -> Option<SelectorState> {
        self.flows.get(&id).map(PathSelector::state)
    }

    fn present(&self, k: DeviceKey) -> bool {
        self.devices.iter().any(|d| d.key == k)
    }

    fn entry(&mut self, pair: PairKey, path: PathKind) -> Option<&mut PathEntry> {
        self.pairs.get_mut(&pair).and_then(|m| m.get_mut(&path))
    }

    fn stats_of(&self, pair: PairKey, now_us: u64) -> StatsMap {
        self.pairs
            .get(&pair)
            .map(|m| m.iter().map(|(p, e)| (*p, e.meter.stats(now_us))).collect())
            .unwrap_or_default()
    }

    fn close(&mut self, id: FlowId, reason: CloseReason, out: &mut Vec<RouterOutput>) {
        if let Some(sel) = self.flows.remove(&id) {
            out.extend(sel.carried().map(|p| RouterOutput::Flow {
                id,
                out: SelectorOutput::Release(p),
            }));
            out.push(RouterOutput::Closed { id, reason });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::Role;
    use crate::measure::ProbeOutcome;
    use crate::selector::SwitchReason;

    const PC: DeviceKey = DeviceKey([1; 32]);
    const PHONE: DeviceKey = DeviceKey([2; 32]);
    const TV: DeviceKey = DeviceKey([3; 32]);

    fn home(phone_gamepad: bool) -> Vec<Device> {
        vec![
            Device {
                key: PC,
                role: Role::Pc,
                gamepad: false,
            },
            Device {
                key: PHONE,
                role: Role::Phone,
                gamepad: phone_gamepad,
            },
            Device {
                key: TV,
                role: Role::Tv,
                gamepad: false,
            },
        ]
    }

    fn router(phone_gamepad: bool) -> Router {
        let mut r = Router::new();
        r.set_devices(&home(phone_gamepad), &mut Vec::new())
            .unwrap();
        r
    }

    fn pair(a: DeviceKey, b: DeviceKey) -> PairKey {
        PairKey::new(a, b).unwrap()
    }

    fn spec(kind: FlowKind, source: DeviceKey, sink: DeviceKey) -> FlowSpec {
        FlowSpec { kind, source, sink }
    }

    /// Ten replies of `rtt_us` sent at `now` and a 20 Mbps burst: viable for every kind.
    fn warm(r: &mut Router, p: PairKey, path: PathKind, now: u64, rtt_us: u64) {
        for _ in 0..10 {
            r.on_probe(
                p,
                path,
                ProbeSample {
                    sent_us: now,
                    outcome: ProbeOutcome::Reply { rtt_us },
                },
            );
        }
        r.on_burst(
            p,
            path,
            BurstSample {
                at_us: now,
                bytes: BURST_BYTES,
                duration_us: 50_000,
            },
        );
    }

    fn poll(r: &mut Router, now: u64) -> Vec<RouterOutput> {
        let mut out = Vec::new();
        r.poll(now, &mut out);
        out
    }

    fn probes(out: &[RouterOutput]) -> Vec<PathKind> {
        out.iter()
            .filter_map(|o| match o {
                RouterOutput::Probe { path, .. } => Some(*path),
                _ => None,
            })
            .collect()
    }

    fn bursts(out: &[RouterOutput]) -> Vec<PathKind> {
        out.iter()
            .filter_map(|o| match o {
                RouterOutput::Burst { path, .. } => Some(*path),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn flows_of_a_pair_share_meters() {
        let mut r = router(true);
        let p = pair(PC, PHONE);
        r.set_paths(PC, PHONE, &[PathKind::SameLan]).unwrap();
        let (video, _) = r.open_flow(spec(FlowKind::Video, PC, PHONE), 0).unwrap();
        let (pad, _) = r
            .open_flow(spec(FlowKind::Controller, PHONE, PC), 0)
            .unwrap();
        poll(&mut r, 0);
        warm(&mut r, p, PathKind::SameLan, 100_000, 5_000);
        poll(&mut r, 100_000);
        for id in [video, pad] {
            assert_eq!(
                r.state(id),
                Some(SelectorState::Active {
                    path: PathKind::SameLan,
                    since_us: 100_000
                })
            );
        }
    }

    #[test]
    fn carried_path_is_never_probed_alternative_every_250ms() {
        let mut r = router(false);
        let p = pair(PC, TV);
        r.set_paths(PC, TV, &[PathKind::UsbCable, PathKind::SameLan])
            .unwrap();
        warm(&mut r, p, PathKind::SameLan, 0, 5_000);
        let (_, initial) = r.open_flow(spec(FlowKind::Audio, PC, TV), 0).unwrap();
        assert_eq!(initial, Some(PathKind::SameLan));
        let mut cable_probes = Vec::new();
        for t in (0..=600_000).step_by(10_000) {
            r.on_probe(
                p,
                PathKind::SameLan,
                ProbeSample {
                    sent_us: t,
                    outcome: ProbeOutcome::Reply { rtt_us: 5_000 },
                },
            );
            let out = poll(&mut r, t);
            assert!(!probes(&out).contains(&PathKind::SameLan));
            if probes(&out).contains(&PathKind::UsbCable) {
                cable_probes.push(t);
            }
        }
        assert_eq!(cable_probes, vec![0, 250_000, 500_000]);
    }

    #[test]
    fn probing_flow_probes_every_20ms() {
        let mut r = router(false);
        r.set_paths(PC, TV, &[PathKind::SameLan, PathKind::WifiDirect])
            .unwrap();
        assert_eq!(
            r.open_flow(spec(FlowKind::Audio, PC, TV), 0).unwrap().1,
            None
        );
        let mut times = Vec::new();
        for t in (0..=40_000).step_by(10_000) {
            let out = poll(&mut r, t);
            if !out.is_empty() {
                assert_eq!(probes(&out), vec![PathKind::SameLan, PathKind::WifiDirect]);
                times.push(t);
            }
        }
        assert_eq!(times, vec![0, 20_000, 40_000]);
    }

    #[test]
    fn burst_every_30s_for_video_alternatives_only() {
        let mut r = router(false);
        let p = pair(PC, TV);
        r.set_paths(PC, TV, &[PathKind::SameLan, PathKind::WifiDirect])
            .unwrap();
        r.set_paths(PC, PHONE, &[PathKind::SameLan, PathKind::WifiDirect])
            .unwrap();
        warm(&mut r, p, PathKind::SameLan, 0, 5_000);
        warm(&mut r, pair(PC, PHONE), PathKind::SameLan, 0, 5_000);
        assert_eq!(
            r.open_flow(spec(FlowKind::Video, PC, TV), 0).unwrap().1,
            Some(PathKind::SameLan)
        );
        r.open_flow(spec(FlowKind::Audio, PC, PHONE), 0).unwrap();
        let mut burst_times = Vec::new();
        for t in (0..=30_000_000).step_by(10_000) {
            for q in [p, pair(PC, PHONE)] {
                r.on_probe(
                    q,
                    PathKind::SameLan,
                    ProbeSample {
                        sent_us: t,
                        outcome: ProbeOutcome::Reply { rtt_us: 5_000 },
                    },
                );
            }
            let out = poll(&mut r, t);
            let b = bursts(&out);
            if !b.is_empty() {
                assert_eq!(b, vec![PathKind::WifiDirect]);
                // Results are reported: the next burst still comes 30 s later, before this one expires.
                r.on_burst(
                    p,
                    PathKind::WifiDirect,
                    BurstSample {
                        at_us: t,
                        bytes: BURST_BYTES,
                        duration_us: 50_000,
                    },
                );
                assert!(
                    out.iter()
                        .all(|o| !matches!(o, RouterOutput::Burst { pair, .. } if *pair != p))
                );
                burst_times.push(t);
            }
        }
        assert_eq!(burst_times, vec![0, 30_000_000]);
    }

    #[test]
    fn warm_links_start_active() {
        let mut r = router(false);
        let p = pair(PC, TV);
        r.set_paths(PC, TV, &[PathKind::SameLan]).unwrap();
        warm(&mut r, p, PathKind::SameLan, 0, 5_000);
        let (id, initial) = r.open_flow(spec(FlowKind::Video, PC, TV), 0).unwrap();
        assert_eq!(initial, Some(PathKind::SameLan));
        assert_eq!(
            poll(&mut r, 0),
            vec![
                RouterOutput::Flow {
                    id,
                    out: SelectorOutput::Carry(PathKind::SameLan)
                },
                RouterOutput::Flow {
                    id,
                    out: SelectorOutput::Switched {
                        from: None,
                        to: PathKind::SameLan,
                        reason: SwitchReason::Initial
                    },
                },
            ]
        );
    }

    #[test]
    fn relay_must_be_a_third_present_device() {
        let mut r = router(false);
        assert_eq!(
            r.set_paths(PC, TV, &[PathKind::SameLan, PathKind::ViaDevice(TV)]),
            Err(RouteError::BadRelay)
        );
        assert_eq!(
            r.set_paths(PC, TV, &[PathKind::ViaDevice(DeviceKey([9; 32]))]),
            Err(RouteError::BadRelay)
        );
        assert_eq!(r.paths(pair(PC, TV)).count(), 0);
        assert_eq!(
            r.set_paths(PC, DeviceKey([9; 32]), &[PathKind::SameLan]),
            Err(RouteError::UnknownDevice)
        );
        assert_eq!(
            r.set_paths(PC, PC, &[PathKind::SameLan]),
            Err(RouteError::SameDevice)
        );
        let mut nine: Vec<PathKind> = vec![
            PathKind::UsbCable,
            PathKind::SameLan,
            PathKind::PcHotspot,
            PathKind::WifiDirect,
            PathKind::InternetRelay,
            PathKind::ViaDevice(PHONE),
        ];
        let mut more = home(false);
        for b in 10..13u8 {
            more.push(Device {
                key: DeviceKey([b; 32]),
                role: Role::Phone,
                gamepad: false,
            });
            nine.push(PathKind::ViaDevice(DeviceKey([b; 32])));
        }
        r.set_devices(&more, &mut Vec::new()).unwrap();
        assert_eq!(r.set_paths(PC, TV, &nine), Err(RouteError::TooManyPaths));
        // Duplicates count once.
        let mut eight = nine[..8].to_vec();
        eight.push(PathKind::SameLan);
        assert_eq!(r.set_paths(PC, TV, &eight), Ok(()));
        assert_eq!(r.paths(pair(PC, TV)).count(), 8);
    }

    #[test]
    fn set_paths_keeps_meters_of_listed_paths_only() {
        let mut r = router(false);
        let p = pair(PC, TV);
        r.set_paths(PC, TV, &[PathKind::SameLan, PathKind::WifiDirect])
            .unwrap();
        warm(&mut r, p, PathKind::SameLan, 0, 5_000);
        warm(&mut r, p, PathKind::WifiDirect, 0, 5_000);
        r.set_paths(TV, PC, &[PathKind::SameLan, PathKind::UsbCable])
            .unwrap();
        let stats = r.stats_of(p, 0);
        assert_eq!(
            stats.keys().copied().collect::<Vec<_>>(),
            vec![PathKind::UsbCable, PathKind::SameLan]
        );
        assert_eq!(stats[&PathKind::SameLan].replies, 10);
        assert_eq!(stats[&PathKind::UsbCable].replies, 0);
    }

    #[test]
    fn limits_devices_and_flows() {
        let mut r = router(false);
        let many: Vec<Device> = (0..17u8)
            .map(|b| Device {
                key: DeviceKey([b; 32]),
                role: Role::Phone,
                gamepad: false,
            })
            .collect();
        assert_eq!(
            r.set_devices(&many, &mut Vec::new()),
            Err(RouteError::TooManyDevices)
        );
        assert!(
            r.set_paths(PC, TV, &[PathKind::SameLan]).is_ok(),
            "the refused call changed nothing"
        );
        for _ in 0..MAX_FLOWS {
            r.open_flow(spec(FlowKind::Video, PC, TV), 0).unwrap();
        }
        assert_eq!(
            r.open_flow(spec(FlowKind::Video, PC, TV), 0),
            Err(RouteError::TooManyFlows)
        );
        assert_eq!(
            r.open_flow(spec(FlowKind::Mic, PHONE, TV), 0),
            Err(RouteError::SinkNotPc)
        );
    }

    #[test]
    fn flow_ids_are_never_reused() {
        let mut r = router(false);
        let (a, _) = r.open_flow(spec(FlowKind::Video, PC, TV), 0).unwrap();
        r.close_flow(a, &mut Vec::new()).unwrap();
        let (b, _) = r.open_flow(spec(FlowKind::Video, PC, TV), 0).unwrap();
        assert_eq!((a, b), (FlowId(0), FlowId(1)));
    }

    #[test]
    fn forgotten_device_closes_its_flows_and_relays() {
        let mut r = router(false);
        r.set_paths(PC, TV, &[PathKind::SameLan]).unwrap();
        r.set_paths(PC, PHONE, &[PathKind::SameLan, PathKind::ViaDevice(TV)])
            .unwrap();
        warm(&mut r, pair(PC, TV), PathKind::SameLan, 0, 5_000);
        let (id, _) = r.open_flow(spec(FlowKind::Video, PC, TV), 0).unwrap();
        poll(&mut r, 0);
        let mut out = Vec::new();
        r.set_devices(&home(false)[..2], &mut out).unwrap();
        assert_eq!(
            out,
            vec![
                RouterOutput::Flow {
                    id,
                    out: SelectorOutput::Release(PathKind::SameLan)
                },
                RouterOutput::Closed {
                    id,
                    reason: CloseReason::DeviceGone
                },
            ]
        );
        assert_eq!(
            r.paths(pair(PC, PHONE)).collect::<Vec<_>>(),
            vec![PathKind::SameLan]
        );
        assert_eq!(r.paths(pair(PC, TV)).count(), 0);
        assert_eq!(r.flows().count(), 0);
    }

    #[test]
    fn gamepad_gone_closes_controller_flow() {
        let mut r = router(true);
        r.set_paths(PC, PHONE, &[PathKind::SameLan]).unwrap();
        warm(&mut r, pair(PC, PHONE), PathKind::SameLan, 0, 5_000);
        let (id, _) = r
            .open_flow(spec(FlowKind::Controller, PHONE, PC), 0)
            .unwrap();
        let (video, _) = r.open_flow(spec(FlowKind::Video, PC, PHONE), 0).unwrap();
        poll(&mut r, 0);
        let mut out = Vec::new();
        r.set_devices(&home(false), &mut out).unwrap();
        assert_eq!(
            out,
            vec![
                RouterOutput::Flow {
                    id,
                    out: SelectorOutput::Release(PathKind::SameLan)
                },
                RouterOutput::Closed {
                    id,
                    reason: CloseReason::GamepadGone
                },
            ]
        );
        assert!(r.state(video).is_some());
    }

    #[test]
    fn close_flow_releases_what_it_carried() {
        let mut r = router(false);
        let p = pair(PC, TV);
        r.set_paths(PC, TV, &[PathKind::SameLan, PathKind::PcHotspot])
            .unwrap();
        warm(&mut r, p, PathKind::SameLan, 0, 40_000);
        let (id, _) = r.open_flow(spec(FlowKind::Audio, PC, TV), 0).unwrap();
        poll(&mut r, 0);
        let t0 = 10_000_000;
        for t in [t0, t0 + 3_000_000] {
            warm(&mut r, p, PathKind::SameLan, t, 40_000);
            warm(&mut r, p, PathKind::PcHotspot, t, 10_000);
            poll(&mut r, t);
        }
        assert!(matches!(r.state(id), Some(SelectorState::Switching { .. })));
        let mut out = Vec::new();
        r.close_flow(id, &mut out).unwrap();
        assert_eq!(
            out,
            vec![
                RouterOutput::Flow {
                    id,
                    out: SelectorOutput::Release(PathKind::SameLan)
                },
                RouterOutput::Flow {
                    id,
                    out: SelectorOutput::Release(PathKind::PcHotspot)
                },
                RouterOutput::Closed {
                    id,
                    reason: CloseReason::Requested
                },
            ]
        );
        assert_eq!(r.close_flow(id, &mut out), Err(RouteError::UnknownFlow));
    }

    #[test]
    fn removed_path_makes_its_flow_fail_over() {
        let mut r = router(false);
        let p = pair(PC, TV);
        r.set_paths(PC, TV, &[PathKind::UsbCable, PathKind::SameLan])
            .unwrap();
        warm(&mut r, p, PathKind::UsbCable, 0, 5_000);
        warm(&mut r, p, PathKind::SameLan, 0, 8_000);
        let (id, initial) = r.open_flow(spec(FlowKind::Audio, PC, TV), 0).unwrap();
        assert_eq!(initial, Some(PathKind::UsbCable));
        poll(&mut r, 0);
        r.set_paths(PC, TV, &[PathKind::SameLan]).unwrap();
        let out = poll(&mut r, 10_000);
        assert!(out.contains(&RouterOutput::Flow {
            id,
            out: SelectorOutput::Switched {
                from: Some(PathKind::UsbCable),
                to: PathKind::SameLan,
                reason: SwitchReason::Failover
            }
        }));
    }
}
