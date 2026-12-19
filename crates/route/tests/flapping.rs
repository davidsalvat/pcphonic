//! No-flapping properties of the path selector, through the public API: simulated paths with noisy round trips feed
//! one `PathMeter` each, and the selector must never switch more than once per dwell window.

use pcphonic_route::selector::MIN_DWELL_US;
use pcphonic_route::{
    DeviceKey, Flow, FlowId, FlowKind, FlowSpec, PathKind, PathMeter, PathSelector, ProbeOutcome,
    ProbeSample, SelectorOutput, StatsMap, SwitchReason,
};
use proptest::prelude::*;

const TICK_US: u64 = 10_000;
const CARRIED_FEED_US: u64 = 50_000;
const ARRIVAL_DELAY_US: u64 = 20_000;
const DURATION_US: u64 = 120_000_000;

#[derive(Clone, Debug)]
struct SimPath {
    kind: PathKind,
    base_us: u64,
    noise_us: Vec<u64>,
    loss_permille: u16,
}

/// Runs one audio flow over `paths` for `duration_us` and returns every output with the time of its poll.
fn simulate(paths: &[SimPath], duration_us: u64) -> Vec<(u64, SelectorOutput)> {
    let flow = Flow {
        id: FlowId(0),
        spec: FlowSpec {
            kind: FlowKind::Audio,
            source: DeviceKey([1; 32]),
            sink: DeviceKey([2; 32]),
        },
    };
    let mut selector = PathSelector::new(flow, None, 0);
    let mut meters: Vec<PathMeter> = paths.iter().map(|_| PathMeter::new()).collect();
    let mut sample_index: Vec<u64> = vec![0; paths.len()];
    let mut last_sample: Vec<Option<u64>> = vec![None; paths.len()];
    let mut arrival: Option<(PathKind, u64)> = None;
    let mut all = Vec::new();
    let mut now = 0;
    while now <= duration_us {
        for (i, p) in paths.iter().enumerate() {
            let carried = selector.carried().any(|c| c == p.kind);
            let interval = if carried {
                Some(CARRIED_FEED_US)
            } else {
                selector.probe_interval(p.kind, now)
            };
            let due = interval.is_some_and(|iv| last_sample[i].is_none_or(|l| now >= l + iv));
            if due {
                let n = sample_index[i];
                let loss = u64::from(p.loss_permille);
                let lost = n * loss / 1000 != (n + 1) * loss / 1000;
                let rtt_us = p.base_us + p.noise_us[(n as usize) % p.noise_us.len()];
                let outcome = if lost {
                    ProbeOutcome::Lost
                } else {
                    ProbeOutcome::Reply { rtt_us }
                };
                meters[i].push_probe(ProbeSample {
                    sent_us: now,
                    outcome,
                });
                sample_index[i] += 1;
                last_sample[i] = Some(now);
            }
        }
        if let Some((to, at)) = arrival
            && now >= at
        {
            selector.on_first_arrival(to, now);
            arrival = None;
        }
        let stats: StatsMap = paths
            .iter()
            .zip(&meters)
            .map(|(p, m)| (p.kind, m.stats(now)))
            .collect();
        let mut out = Vec::new();
        selector.poll(now, &stats, &mut out);
        for o in &out {
            if let SelectorOutput::Carry(to) = *o
                && !out
                    .iter()
                    .any(|x| matches!(x, SelectorOutput::Switched { .. }))
            {
                arrival = Some((to, now + ARRIVAL_DELAY_US));
            }
        }
        all.extend(out.into_iter().map(|o| (now, o)));
        now += TICK_US;
    }
    all
}

/// Poll times at which a quality switch started: a `Carry` with no `Release` or `Switched` in the same poll.
fn quality_switch_starts(outputs: &[(u64, SelectorOutput)]) -> Vec<u64> {
    outputs
        .iter()
        .filter(|(t, o)| {
            matches!(o, SelectorOutput::Carry(_))
                && !outputs.iter().any(|(t2, o2)| {
                    t2 == t
                        && matches!(
                            o2,
                            SelectorOutput::Release(_) | SelectorOutput::Switched { .. }
                        )
                })
        })
        .map(|(t, _)| *t)
        .collect()
}

fn path_kind() -> impl Strategy<Value = Vec<PathKind>> {
    proptest::sample::subsequence(
        vec![
            PathKind::UsbCable,
            PathKind::SameLan,
            PathKind::PcHotspot,
            PathKind::WifiDirect,
        ],
        2..=3,
    )
}

fn sim_path(kind: PathKind) -> impl Strategy<Value = SimPath> {
    (
        proptest::sample::select(vec![5_000u64, 8_000, 12_000, 20_000, 35_000]),
        proptest::collection::vec(0..=30_000u64, 1..64),
        0..=150u16,
    )
        .prop_map(move |(base_us, noise_us, loss_permille)| SimPath {
            kind,
            base_us,
            noise_us,
            loss_permille,
        })
}

fn sim_paths() -> impl Strategy<Value = Vec<SimPath>> {
    path_kind().prop_flat_map(|kinds| kinds.into_iter().map(sim_path).collect::<Vec<_>>())
}

proptest! {
    // Each case simulates 120 s at 10 ms ticks (12 000 polls): 64 cases keep the debug-mode suite near 10 s. No
    // failure-persistence file: an integration test has no lib.rs for proptest to find.
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]
    #[test]
    fn never_more_than_one_better_switch_per_10s(paths in sim_paths()) {
        let outputs = simulate(&paths, DURATION_US);
        let failovers = outputs
            .iter()
            .filter(|(_, o)| matches!(o, SelectorOutput::Switched { reason: SwitchReason::Failover, .. }))
            .count();
        prop_assert_eq!(failovers, 0);
        let starts = quality_switch_starts(&outputs);
        for w in starts.windows(2) {
            prop_assert!(w[1] - w[0] >= MIN_DWELL_US, "switch starts {:?}", starts);
        }
    }

    #[test]
    fn equal_paths_with_small_noise_never_switch(
        base_us in proptest::sample::select(vec![5_000u64, 8_000, 12_000, 20_000, 35_000]),
        noise_a in proptest::collection::vec(0..=4_000u64, 1..64),
        noise_b in proptest::collection::vec(0..=4_000u64, 1..64),
    ) {
        let paths = [
            SimPath { kind: PathKind::SameLan, base_us, noise_us: noise_a, loss_permille: 0 },
            SimPath { kind: PathKind::PcHotspot, base_us, noise_us: noise_b, loss_permille: 0 },
        ];
        let outputs = simulate(&paths, DURATION_US);
        let switched: Vec<_> = outputs
            .iter()
            .filter_map(|(_, o)| match o {
                SelectorOutput::Switched { reason, .. } => Some(*reason),
                _ => None,
            })
            .collect();
        prop_assert_eq!(switched, vec![SwitchReason::Initial]);
    }
}
