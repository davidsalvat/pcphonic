//! End-to-end play sessions through the public API: the planner builds the flows, the router picks and switches
//! their paths as links come, go and the gamepad moves.

use std::collections::BTreeSet;

use pcphonic_route::plan::{PlayRequest, diff_flows, play_flows};
use pcphonic_route::selector::MIN_DWELL_US;
use pcphonic_route::{
    BurstSample, CloseReason, Device, DeviceKey, Flow, FlowId, FlowKind, PairKey, PathKind,
    ProbeOutcome, ProbeSample, Role, Router, RouterOutput, SelectorOutput, SwitchReason,
};

const PC: DeviceKey = DeviceKey([1; 32]);
const PHONE: DeviceKey = DeviceKey([2; 32]);
const TV: DeviceKey = DeviceKey([3; 32]);
const TICK_US: u64 = 10_000;
const FEED_US: u64 = 50_000;

fn home(phone_pad: bool, tv_pad: bool) -> Vec<Device> {
    vec![
        Device {
            key: PC,
            role: Role::Pc,
            gamepad: false,
        },
        Device {
            key: PHONE,
            role: Role::Phone,
            gamepad: phone_pad,
        },
        Device {
            key: TV,
            role: Role::Tv,
            gamepad: tv_pad,
        },
    ]
}

fn pair(a: DeviceKey, b: DeviceKey) -> PairKey {
    PairKey::new(a, b).expect("different devices")
}

fn reply(r: &mut Router, p: PairKey, path: PathKind, now: u64, rtt_us: u64) {
    r.on_probe(
        p,
        path,
        ProbeSample {
            sent_us: now,
            outcome: ProbeOutcome::Reply { rtt_us },
        },
    );
}

/// Ten replies and a 20 Mbps burst at `now`: viable for every kind.
fn warm(r: &mut Router, p: PairKey, path: PathKind, now: u64, rtt_us: u64) {
    (0..10).for_each(|_| reply(r, p, path, now, rtt_us));
    r.on_burst(
        p,
        path,
        BurstSample {
            at_us: now,
            bytes: 125_000,
            duration_us: 50_000,
        },
    );
}

fn router(devices: &[Device]) -> Router {
    let mut r = Router::new();
    r.set_devices(devices, &mut Vec::new())
        .expect("a small home");
    r
}

#[test]
fn pc_to_tv_picks_lan_not_the_phone() {
    let devices = home(true, false);
    let mut r = router(&devices);
    let relay = PathKind::ViaDevice(PHONE);
    r.set_paths(PC, TV, &[PathKind::SameLan, relay]).unwrap();
    r.set_paths(PC, PHONE, &[PathKind::UsbCable, PathKind::SameLan])
        .unwrap();
    warm(&mut r, pair(PC, TV), PathKind::SameLan, 0, 30_000);
    warm(&mut r, pair(PC, TV), relay, 0, 1_000);
    warm(&mut r, pair(PC, PHONE), PathKind::UsbCable, 0, 9_000);
    warm(&mut r, pair(PC, PHONE), PathKind::SameLan, 0, 7_000);
    let specs = play_flows(
        &devices,
        &PlayRequest {
            pc: PC,
            screen: TV,
            mic_from: None,
        },
    )
    .unwrap();
    let picks: Vec<(FlowKind, Option<PathKind>)> = specs
        .iter()
        .map(|s| (s.kind, r.open_flow(*s, 0).unwrap().1))
        .collect();
    assert_eq!(
        picks,
        vec![
            // D8: the phone is not the video relay while the LAN works, even 29 ms slower.
            (FlowKind::Video, Some(PathKind::SameLan)),
            // Each flow is routed on its own: sound may take the relay (1 + 10 ms < 30 ms).
            (FlowKind::Audio, Some(relay)),
            // 9 ms and 7 ms share a 5 ms bucket: the cable wins on battery.
            (FlowKind::Controller, Some(PathKind::UsbCable)),
        ]
    );
}

/// A one-pair simulation: answers probes and bursts on the paths that are up, feeds carried paths every 50 ms.
struct Sim {
    router: Router,
    pair: PairKey,
    rtt: Vec<(PathKind, u64)>,
    down: BTreeSet<PathKind>,
    carried: BTreeSet<PathKind>,
    now: u64,
}

impl Sim {
    fn step(&mut self) -> Vec<RouterOutput> {
        if self.now.is_multiple_of(FEED_US) {
            for &path in &self.carried {
                if !self.down.contains(&path) {
                    let rtt = self.rtt_of(path);
                    reply(&mut self.router, self.pair, path, self.now, rtt);
                }
            }
        }
        let mut out = Vec::new();
        self.router.poll(self.now, &mut out);
        for o in &out {
            match *o {
                RouterOutput::Probe { path, .. } if !self.down.contains(&path) => {
                    let rtt = self.rtt_of(path);
                    reply(&mut self.router, self.pair, path, self.now, rtt);
                }
                RouterOutput::Burst { path, .. } if !self.down.contains(&path) => {
                    self.router.on_burst(
                        self.pair,
                        path,
                        BurstSample {
                            at_us: self.now,
                            bytes: 125_000,
                            duration_us: 50_000,
                        },
                    )
                }
                RouterOutput::Flow {
                    out: SelectorOutput::Carry(p),
                    ..
                } => {
                    self.carried.insert(p);
                }
                RouterOutput::Flow {
                    out: SelectorOutput::Release(p),
                    ..
                } => {
                    self.carried.remove(&p);
                }
                _ => {}
            }
        }
        self.now += TICK_US;
        out
    }

    fn rtt_of(&self, path: PathKind) -> u64 {
        self.rtt
            .iter()
            .find(|(p, _)| *p == path)
            .map_or(0, |(_, r)| *r)
    }

    /// Steps through every poll up to `limit_us`.
    fn run_to(&mut self, limit_us: u64) {
        while self.now <= limit_us {
            self.step();
        }
    }

    /// Steps until `until` returns true for a poll's outputs; returns that poll's time and outputs.
    fn run_until(
        &mut self,
        limit_us: u64,
        until: impl Fn(&[RouterOutput]) -> bool,
    ) -> (u64, Vec<RouterOutput>) {
        while self.now <= limit_us {
            let t = self.now;
            let out = self.step();
            if until(&out) {
                return (t, out);
            }
        }
        panic!("nothing happened before {limit_us}");
    }
}

fn flow_out(id: FlowId, out: SelectorOutput) -> RouterOutput {
    RouterOutput::Flow { id, out }
}

#[test]
fn lan_dies_mid_game_and_comes_back() {
    let mut r = router(&home(false, false));
    let p = pair(PC, TV);
    let (lan, direct) = (PathKind::SameLan, PathKind::WifiDirect);
    r.set_paths(PC, TV, &[lan, direct]).unwrap();
    warm(&mut r, p, lan, 0, 10_000);
    warm(&mut r, p, direct, 0, 20_000);
    let (id, initial) = r
        .open_flow(
            pcphonic_route::FlowSpec {
                kind: FlowKind::Video,
                source: PC,
                sink: TV,
            },
            0,
        )
        .unwrap();
    assert_eq!(initial, Some(lan));
    let mut sim = Sim {
        router: r,
        pair: p,
        rtt: vec![(lan, 10_000), (direct, 20_000)],
        down: BTreeSet::new(),
        carried: BTreeSet::new(),
        now: 0,
    };
    sim.run_to(2_000_000);

    // The LAN stops answering: its last report was sent at 2.0 s and came back 10 ms later. Failover 250 ms after
    // that reply, at the first poll on or past 2.26 s.
    let last_reply = 2_010_000;
    sim.down.insert(lan);
    let (t_fail, out) = sim.run_until(3_000_000, |o| {
        !o.is_empty() && o.iter().any(|x| matches!(x, RouterOutput::Flow { .. }))
    });
    assert_eq!(
        out.iter()
            .filter(|o| matches!(o, RouterOutput::Flow { .. }))
            .copied()
            .collect::<Vec<_>>(),
        vec![
            flow_out(id, SelectorOutput::Release(lan)),
            flow_out(id, SelectorOutput::Carry(direct)),
            flow_out(
                id,
                SelectorOutput::Switched {
                    from: Some(lan),
                    to: direct,
                    reason: SwitchReason::Failover
                }
            ),
        ]
    );
    assert_eq!(t_fail, last_reply + 250_000);

    // The LAN comes back at 4 s, clearly better (10 ms vs 20 ms). The switch back waits for the dwell after the
    // failover and keeps the Wi‑Fi Direct path until the first frame arrives on the LAN.
    sim.run_to(4_000_000);
    sim.down.remove(&lan);
    let (t_start, out) = sim.run_until(30_000_000, |o| {
        o.contains(&flow_out(id, SelectorOutput::Carry(lan)))
    });
    assert!(t_start >= t_fail + MIN_DWELL_US, "{t_start} {t_fail}");
    assert!(!out.iter().any(|o| matches!(
        o,
        RouterOutput::Flow {
            out: SelectorOutput::Release(_),
            ..
        }
    )));
    for _ in 0..30 {
        let out = sim.step();
        assert!(
            !out.iter().any(|o| matches!(o, RouterOutput::Flow { .. })),
            "{out:?}"
        );
    }
    let t_arrival = sim.now;
    sim.router.on_first_arrival(id, lan, t_arrival);
    let out = sim.step();
    assert_eq!(
        out.iter()
            .filter(|o| matches!(o, RouterOutput::Flow { .. }))
            .copied()
            .collect::<Vec<_>>(),
        vec![
            flow_out(id, SelectorOutput::Release(direct)),
            flow_out(
                id,
                SelectorOutput::Switched {
                    from: Some(direct),
                    to: lan,
                    reason: SwitchReason::Better
                }
            ),
        ]
    );
    assert_eq!(sim.carried, BTreeSet::from([lan]));
}

#[test]
fn gamepad_moves_to_tv_mid_session() {
    let devices = home(true, false);
    let mut r = router(&devices);
    let relay = PathKind::ViaDevice(PHONE);
    r.set_paths(PC, TV, &[PathKind::SameLan, relay]).unwrap();
    r.set_paths(PC, PHONE, &[PathKind::SameLan]).unwrap();
    warm(&mut r, pair(PC, TV), PathKind::SameLan, 0, 20_000);
    warm(&mut r, pair(PC, TV), relay, 0, 1_000);
    warm(&mut r, pair(PC, PHONE), PathKind::SameLan, 0, 5_000);
    let req = PlayRequest {
        pc: PC,
        screen: TV,
        mic_from: None,
    };
    for s in play_flows(&devices, &req).unwrap() {
        r.open_flow(s, 0).unwrap();
    }
    let mut out = Vec::new();
    r.poll(0, &mut out);
    let pad = r
        .flows()
        .find(|f| f.spec.kind == FlowKind::Controller)
        .expect("a controller flow")
        .id;

    // The gamepad is now paired to the TV.
    let moved = home(false, true);
    let mut out = Vec::new();
    r.set_devices(&moved, &mut out).unwrap();
    assert_eq!(
        out,
        vec![
            flow_out(pad, SelectorOutput::Release(PathKind::SameLan)),
            RouterOutput::Closed {
                id: pad,
                reason: CloseReason::GamepadGone
            },
        ]
    );
    let open: Vec<Flow> = r.flows().copied().collect();
    let diff = diff_flows(&open, &play_flows(&moved, &req).unwrap());
    assert!(diff.to_close.is_empty());
    assert_eq!(
        diff.to_open,
        vec![pcphonic_route::FlowSpec {
            kind: FlowKind::Controller,
            source: TV,
            sink: PC
        }]
    );
    let (new_pad, initial) = r.open_flow(diff.to_open[0], 0).unwrap();
    assert_eq!(initial, Some(PathKind::SameLan));
    for t in (0..=1_000_000).step_by(10_000) {
        reply(&mut r, pair(PC, TV), PathKind::SameLan, t, 20_000);
        let mut out = Vec::new();
        r.poll(t, &mut out);
        assert!(!out.contains(&flow_out(new_pad, SelectorOutput::Carry(relay))));
    }
    assert!(r.state(new_pad).is_some_and(|s| matches!(
        s,
        pcphonic_route::SelectorState::Active {
            path: PathKind::SameLan,
            ..
        }
    )));
}
