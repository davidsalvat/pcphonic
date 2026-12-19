//! The whole video loop over a simulated lossy channel: fragmenter → sender video queue →
//! bottleneck link → loss/reorder/delay → reassembler → reports and keyframe requests back to
//! the rate controller and keyframe gate.
//!
//! Test code only and deterministic (seeded). The sender queue models the WS5 scheduler's video
//! queue (spec §7.1, WS5 plan): it holds at most two frames and drops the oldest whole frame when
//! a third arrives; the link drains it at the bottleneck rate.

use pcphonic_video::{
    AccessUnit, Fragment, FragmentHeader, Fragmenter, KeyframeGate, KeyframeRequester, PushOutcome,
    QualityStep, RateController, RateDecision, Reassembler, ReportBuilder, VideoReport,
};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

/// Datagram overhead on the link beyond the fragment payload (fragment header, QUIC, UDP, IP).
const WIRE_OVERHEAD: u64 = 60;
const TICK_US: u64 = 1_000;
const DECODE_US: u32 = 4_000;

#[derive(Clone, Copy)]
enum Loss {
    None,
    /// Independent loss, parts per million.
    Iid(u64),
    /// Every fragment leaving the link inside `len_us` of each `every_us` period is lost
    /// (Gilbert–Elliott with a deterministic bad state).
    Bursts {
        every_us: u64,
        len_us: u64,
    },
}

struct Cfg {
    seconds: u64,
    /// Bottleneck rate (bits per second) as a function of time.
    link_bps: fn(u64) -> u64,
    loss: Loss,
    one_way_us: u64,
    /// Re-create the sender (frame ids from 0) at this time.
    restart_at_us: Option<u64>,
    seed: u64,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

struct Queued {
    frame_id: u32,
    header: FragmentHeader,
    payload: Vec<u8>,
}

struct Arrival {
    at_us: u64,
    order: u64,
    header: FragmentHeader,
    payload: Vec<u8>,
}

impl PartialEq for Arrival {
    fn eq(&self, o: &Self) -> bool {
        (self.at_us, self.order) == (o.at_us, o.order)
    }
}
impl Eq for Arrival {}
impl PartialOrd for Arrival {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Arrival {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (self.at_us, self.order).cmp(&(o.at_us, o.order))
    }
}

struct Sent {
    at_us: u64,
    /// Bytes still queued from earlier frames, sampled before this frame was queued.
    queued: u32,
    /// One frame's bytes at the bitrate in force before this frame.
    frame_bytes: u32,
    decision: RateDecision,
    /// Sender generation (0 before the restart, 1 after).
    generation: u32,
    frame_id: u32,
}

struct Delivered {
    completed_us: u64,
    delay_us: u64,
    frame_id: u32,
}

#[derive(Default)]
struct Out {
    sent: Vec<Sent>,
    delivered: Vec<Delivered>,
    keyframe_requests: Vec<u64>,
    broken_us: u64,
    resynced_at: Option<u64>,
    frames_dropped_by_queue: u32,
    reports: Vec<(u64, VideoReport)>,
}

struct Sender {
    fragmenter: Fragmenter,
    rate: RateController,
    gate: KeyframeGate,
    next_frame_id: u32,
    next_frame_us: u64,
    force_recovery: bool,
    first: bool,
    last: RateDecision,
}

impl Sender {
    fn new(now_us: u64) -> Self {
        let mut rate = RateController::new(now_us);
        let last = rate.decide(now_us);
        Self {
            fragmenter: Fragmenter::new(0),
            rate,
            gate: KeyframeGate::new(),
            next_frame_id: 0,
            next_frame_us: now_us,
            force_recovery: false,
            first: true,
            last,
        }
    }
}

fn run(cfg: &Cfg) -> Out {
    let mut rng = Rng(cfg.seed | 1);
    let mut out = Out::default();
    let au_data: Vec<u8> = (0..600_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();

    let mut sender = Sender::new(0);
    let mut generation = 0;
    // Sender video queue: fragments of at most two frames, oldest first.
    let mut queue: VecDeque<Queued> = VecDeque::new();
    let mut link_free_us = 0u64;
    let mut in_flight: BinaryHeap<Reverse<Arrival>> = BinaryHeap::new();
    let mut order = 0u64;
    let mut reports: VecDeque<(u64, VideoReport)> = VecDeque::new();
    let mut requests: VecDeque<u64> = VecDeque::new();

    let mut reassembler = Reassembler::new(0);
    let mut builder = ReportBuilder::new();
    let mut requester = KeyframeRequester::new();

    let end = cfg.seconds * 1_000_000;
    let mut t = 0u64;
    while t < end {
        // --- PC: feedback from the phone.
        while reports.front().is_some_and(|&(at, _)| at <= t) {
            if let Some((at, r)) = reports.pop_front() {
                sender.rate.on_report(&r, at);
            }
        }
        while requests.front().is_some_and(|&at| at <= t) {
            if let Some(at) = requests.pop_front()
                && sender.gate.on_request(at)
            {
                sender.force_recovery = true;
            }
        }
        if cfg.restart_at_us.is_some_and(|r| t >= r && generation == 0) {
            generation = 1;
            sender = Sender::new(t);
            queue.clear();
        }

        // --- PC: encode and queue one frame when due.
        if t >= sender.next_frame_us {
            let queued: u64 = queue
                .iter()
                .map(|q| q.payload.len() as u64 + WIRE_OVERHEAD)
                .sum();
            let queued = u32::try_from(queued).unwrap_or(u32::MAX);
            let frame_bytes = sender.last.bitrate_bps / 8 / sender.last.step.fps();
            sender.rate.on_queue(queued, t);
            let d = sender.rate.decide(t);
            sender.last = d;
            let size = (d.bitrate_bps / 8 / d.step.fps()) as usize;
            let keyframe = sender.first || sender.force_recovery;
            sender.first = false;
            sender.force_recovery = false;
            let frame_id = sender.next_frame_id;
            sender.next_frame_id = frame_id.wrapping_add(1);
            out.sent.push(Sent {
                at_us: t,
                queued,
                frame_bytes,
                decision: d,
                generation,
                frame_id,
            });
            let au = AccessUnit {
                data: &au_data[..size],
                frame_id,
                capture_time_us: t,
                keyframe,
            };
            let batch = sender
                .fragmenter
                .fragment(&au, d.fec_pct)
                .expect("fragment");
            sender.rate.on_frame_sent(frame_id, t);
            // WS5: a third frame drops the oldest whole frame still queued.
            let frames: Vec<u32> = {
                let mut ids: Vec<u32> = queue.iter().map(|q| q.frame_id).collect();
                ids.dedup();
                ids
            };
            if frames.len() >= 2 {
                let oldest = frames[0];
                queue.retain(|q| q.frame_id != oldest);
                out.frames_dropped_by_queue += 1;
            }
            for fr in batch.iter() {
                queue.push_back(Queued {
                    frame_id,
                    header: fr.header,
                    payload: fr.payload.to_vec(),
                });
            }
            sender.next_frame_us += 1_000_000 / u64::from(d.step.fps());
        }

        // --- Link: send what starts within this tick.
        while link_free_us < t + TICK_US {
            let Some(q) = queue.pop_front() else { break };
            let start = link_free_us.max(t);
            let bits = (q.payload.len() as u64 + WIRE_OVERHEAD) * 8;
            let ser = bits * 1_000_000 / (cfg.link_bps)(start);
            let done = start + ser.max(1);
            link_free_us = done;
            let lost = match cfg.loss {
                Loss::None => false,
                Loss::Iid(ppm) => rng.next() % 1_000_000 < ppm,
                Loss::Bursts { every_us, len_us } => done >= every_us && done % every_us < len_us,
            };
            if !lost {
                // Reordering within about ±3 fragments.
                let jitter = rng.next() % (3 * ser + 1);
                order += 1;
                in_flight.push(Reverse(Arrival {
                    at_us: done + cfg.one_way_us + jitter,
                    order,
                    header: q.header,
                    payload: q.payload,
                }));
            }
        }

        // --- Phone: receive, reassemble, decode, report.
        while in_flight.peek().is_some_and(|a| a.0.at_us <= t) {
            if let Some(Reverse(a)) = in_flight.pop() {
                let out_push = reassembler.push(
                    &Fragment {
                        header: a.header,
                        payload: &a.payload,
                    },
                    a.at_us,
                );
                if out_push == PushOutcome::Resynced && out.resynced_at.is_none() {
                    out.resynced_at = Some(a.at_us);
                    requester.reset();
                    builder.reset_stream();
                }
            }
        }
        reassembler.tick(t);
        while let Some(f) = reassembler.take_ready() {
            out.delivered.push(Delivered {
                completed_us: f.completed_at_us,
                delay_us: f.completed_at_us.saturating_sub(f.capture_time_us),
                frame_id: f.frame_id,
            });
            builder.on_frame_complete(f.capture_time_us, f.completed_at_us);
            builder.on_decoded(f.frame_id, DECODE_US);
        }
        reassembler.drain_events(|e| {
            requester.on_close(e, t);
            builder.on_close(e);
        });
        reassembler.fragment_accounting(|e, g| builder.on_fragments(e, g));
        if let Some(r) = builder.poll(t) {
            reports.push_back((t + cfg.one_way_us, r));
            out.reports.push((t, r));
        }
        if requester.poll(t) {
            out.keyframe_requests.push(t);
            requests.push_back(t + cfg.one_way_us);
        }
        if requester.is_broken() {
            out.broken_us += TICK_US;
        }
        t += TICK_US;
    }
    out
}

fn fixed_30_mbps(_: u64) -> u64 {
    30_000_000
}

fn drop_to_6_mbps_at_10_s(t: u64) -> u64 {
    if t < 10_000_000 {
        30_000_000
    } else {
        6_000_000
    }
}

fn cfg(seconds: u64, link_bps: fn(u64) -> u64, loss: Loss) -> Cfg {
    Cfg {
        seconds,
        link_bps,
        loss,
        one_way_us: 3_000,
        restart_at_us: None,
        seed: 0x5EED,
    }
}

/// Frames sent after `from_us` (first generation unless `restart_at_us`) that were delivered.
fn delivered_ratio(out: &Out, from_us: u64) -> f64 {
    let sent: Vec<&Sent> = out.sent.iter().filter(|s| s.at_us >= from_us).collect();
    let mut ids: Vec<u32> = out
        .delivered
        .iter()
        .filter(|d| d.completed_us >= from_us)
        .map(|d| d.frame_id)
        .collect();
    ids.sort_unstable();
    let got = sent
        .iter()
        .filter(|s| ids.binary_search(&s.frame_id).is_ok())
        .count();
    got as f64 / sent.len() as f64
}

fn p95(mut v: Vec<u64>) -> u64 {
    v.sort_unstable();
    v[(v.len() * 95).div_ceil(100) - 1]
}

#[test]
fn clean_link_climbs_to_25_mbps() {
    let out = run(&cfg(60, fixed_30_mbps, Loss::None));
    let ratio = delivered_ratio(&out, 0);
    eprintln!(
        "clean: delivered {ratio:.5}, queue drops {}",
        out.frames_dropped_by_queue
    );
    assert!(ratio >= 0.999, "delivered {ratio}");
    assert!(
        out.sent
            .iter()
            .all(|s| s.decision.step == QualityStep::P1080p60)
    );
    assert!(out.sent.iter().all(|s| s.decision.fec_pct == 10));
    let top = out
        .sent
        .iter()
        .map(|s| s.decision.bitrate_bps)
        .max()
        .unwrap_or(0);
    assert_eq!(top, 25_000_000);
}

#[test]
fn two_percent_random_loss_is_absorbed() {
    let out = run(&cfg(30, fixed_30_mbps, Loss::Iid(20_000)));
    let fec = out
        .sent
        .iter()
        .map(|s| s.decision.fec_pct)
        .max()
        .unwrap_or(0);
    assert!(fec >= 14, "fec {fec}");
    let ratio = delivered_ratio(&out, 2_000_000);
    eprintln!(
        "2 %: fec max {fec}, delivered {ratio:.5}, final {:?}",
        out.sent.last().map(|s| s.decision)
    );
    assert!(ratio >= 0.99, "delivered {ratio}");
}

#[test]
fn bottleneck_drop_to_6_mbps_keeps_delay() {
    let out = run(&cfg(30, drop_to_6_mbps_at_10_s, Loss::None));
    let after: Vec<&Sent> = out.sent.iter().filter(|s| s.at_us >= 11_000_000).collect();
    let small = after.iter().filter(|s| s.queued <= s.frame_bytes).count();
    let share = small as f64 / after.len() as f64;
    eprintln!(
        "drop: queue share {share:.4}, queue drops {}",
        out.frames_dropped_by_queue
    );
    assert!(share >= 0.95, "queue under one frame in {share} of frames");
    let last = out.sent.last().expect("sent").decision.step;
    assert!(last <= QualityStep::P720p60, "{last:?}");
    let baseline = out
        .delivered
        .iter()
        .filter(|d| d.completed_us < 10_000_000)
        .map(|d| d.delay_us)
        .min()
        .expect("baseline");
    let late = p95(out
        .delivered
        .iter()
        .filter(|d| d.completed_us >= 12_000_000)
        .map(|d| d.delay_us)
        .collect());
    eprintln!("drop: p95 {late} µs, baseline {baseline} µs");
    assert!(
        late <= baseline + 30_000,
        "p95 {late} µs, baseline {baseline} µs"
    );
}

#[test]
fn burst_loss_requests_few_keyframes() {
    let loss = Loss::Bursts {
        every_us: 3_000_000,
        len_us: 50_000,
    };
    let out = run(&cfg(30, fixed_30_mbps, loss));
    let bursts = 30_000_000 / 3_000_000 - 1;
    let allowed = bursts + out.broken_us.div_ceil(500_000) as usize;
    eprintln!(
        "bursts: {} requests, broken {} µs, allowed {allowed}",
        out.keyframe_requests.len(),
        out.broken_us
    );
    assert!(
        out.keyframe_requests.len() <= allowed,
        "{} requests, {} bursts, broken {} µs",
        out.keyframe_requests.len(),
        bursts,
        out.broken_us
    );
    assert!(!out.keyframe_requests.is_empty());
}

#[test]
fn restart_mid_stream_recovers() {
    let mut c = cfg(30, fixed_30_mbps, Loss::None);
    c.restart_at_us = Some(20_000_000);
    let out = run(&c);
    let resynced = out.resynced_at.expect("resynced");
    let new_frames: Vec<&Delivered> = out
        .delivered
        .iter()
        .filter(|d| d.completed_us >= resynced)
        .collect();
    let first = new_frames.first().expect("delivery resumes");
    assert!(first.frame_id <= 3, "first new frame {}", first.frame_id);
    let sent_new = out.sent.iter().filter(|s| s.generation == 1).count();
    eprintln!(
        "restart: first {}, delivered {} of {}",
        first.frame_id,
        new_frames.len(),
        sent_new
    );
    assert!(
        new_frames.len() + 3 >= sent_new,
        "{} of {}",
        new_frames.len(),
        sent_new
    );
}

/// Diagnostic: prints the controller around the 30 → 6 Mbps drop.
#[test]
#[ignore = "diagnostic trace"]
fn trace_drop() {
    let out = run(&cfg(16, drop_to_6_mbps_at_10_s, Loss::None));
    for (t, r) in out
        .reports
        .iter()
        .filter(|(t, _)| *t >= 9_700_000 && *t < 11_000_000)
    {
        eprintln!(
            "R {t:>9} seq {} del {} lost {} dmin {} dmax {}",
            r.report_seq, r.frames_delivered, r.frames_lost, r.delay_min_us, r.delay_max_us
        );
    }
    for s in out
        .sent
        .iter()
        .filter(|s| s.at_us >= 9_900_000 && s.at_us < 13_500_000)
        .step_by(3)
    {
        eprintln!(
            "{:>9} q {:>6} fb {:>6} {:?}",
            s.at_us, s.queued, s.frame_bytes, s.decision
        );
    }
}
