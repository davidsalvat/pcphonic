//! Task 8a (spec §10.5): automated, deterministic comparison of the voice path over three
//! transports through the netsim-lite relay ([`common::relay`]): (1) the phase-1 UDP link,
//! (2) QUIC with the congestion floor, (3) QUIC with quinn's default Cubic.
//!
//! A real-time sender thread emits one 480-sample frame every 10 ms against absolute deadlines;
//! the receiver stamps each frame when it reads it. Every timestamp comes from one clock, and
//! delays are measured from the *actual* send timestamp, so the sender's own timer error never
//! counts against a transport. Added delay = arrival − send − the relay's scripted delay for that
//! frame − the relay's own lateness in releasing it (tokio's timer is coarse on Windows; both
//! numbers are logged per packet, and the gross figure is reported too). The relay logs every
//! phone → server packet; the n-th Mic-sized packet it delivers is the n-th frame the receiver
//! reads, since loopback keeps order (the harness asserts the counts match).
//!
//! Ignored in normal runs (~8 min of real time):
//! `cargo nextest run -p pcphonic-transport --test compare --run-ignored only --no-capture`.
//! Writes `target/measurements/phase2-8a.json` and prints a table plus the §10.5 verdict.
//! No audio device and no sound: the frames carry silence and never leave loopback.

#![allow(clippy::unwrap_used, clippy::print_stdout)]

mod common;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use bytes::Bytes;
use common::relay::{Clumps, Fate, Logged, Relay, Script};
use common::*;
use pcphonic_proto::datagram::{self, Datagram, encode_mic};
use pcphonic_proto::wire::{self, AudioHeader, Packet, encode_audio};
use pcphonic_proto::{CODEC_PCM_I16LE, MicHeader, ModState, ModuleId, ModuleOpen};
use pcphonic_transport::legacy::UdpLink;
use pcphonic_transport::{
    CandidateSet, Clock, Congestion, Identity, PcTarget, PhoneEndpoint, PhoneEvent, PhoneSession,
    Server, Source, TrustState,
};
use serde_json::{Value, json};

const FRAME: Duration = Duration::from_millis(10);
/// 30 s per run.
const FRAMES: u32 = 3_000;
const SAMPLES: usize = 480;
/// Time left after the last frame for queues and the relay to drain.
const DRAIN: Duration = Duration::from_secs(1);
const BLACKHOLE_AT: Duration = Duration::from_secs(10);
const BLACKHOLE_LEN: Duration = Duration::from_secs(2);
const CLUMP_EVERY: Duration = Duration::from_secs(1);
const CLUMP_HOLD: Duration = Duration::from_millis(100);
/// QUIC overhead above a Mic datagram (short header, frame header, AEAD tag, a piggybacked ACK).
/// Handshake packets (padded to 1200 bytes) and MTU probes (larger) stay above the window.
const QUIC_OVERHEAD_MAX: usize = 150;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Transport {
    Udp,
    QuicFloor,
    QuicCubic,
}

impl Transport {
    const ALL: [Transport; 3] = [Transport::Udp, Transport::QuicFloor, Transport::QuicCubic];

    fn name(self) -> &'static str {
        match self {
            Transport::Udp => "udp_phase1",
            Transport::QuicFloor => "quic_floor",
            Transport::QuicCubic => "quic_cubic",
        }
    }
}

struct Scenario {
    name: &'static str,
    script: Script,
    seed: u64,
}

fn scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            name: "clean",
            script: Script::default(),
            seed: 81,
        },
        Scenario {
            name: "loss_1pct",
            script: Script {
                loss: 0.01,
                ..Script::default()
            },
            seed: 82,
        },
        Scenario {
            name: "jitter_5ms_pm3ms",
            script: Script {
                delay: Duration::from_millis(5),
                jitter: Duration::from_millis(3),
                ..Script::default()
            },
            seed: 83,
        },
        Scenario {
            name: "clumps_100ms_every_1s",
            script: Script {
                clumps: Some(Clumps {
                    every: CLUMP_EVERY,
                    hold: CLUMP_HOLD,
                }),
                ..Script::default()
            },
            seed: 84,
        },
        Scenario {
            name: "blackhole_2s_at_10s",
            script: Script {
                blackholes: vec![(BLACKHOLE_AT, BLACKHOLE_LEN)],
                ..Script::default()
            },
            seed: 85,
        },
    ]
}

/// Microseconds since `epoch`: the one clock of the whole harness.
fn harness_clock(epoch: Instant) -> Clock {
    Arc::new(move || u64::try_from(epoch.elapsed().as_micros()).unwrap())
}

fn us_since(epoch: Instant, t: Instant) -> u64 {
    u64::try_from(t.saturating_duration_since(epoch).as_micros()).unwrap()
}

/// One frame as the sender saw it.
#[derive(Clone, Copy)]
struct Sent {
    /// Scheduled time (µs).
    deadline_us: u64,
    /// Actual send timestamp, taken right before the send call (µs).
    at_us: u64,
    /// The transport accepted the frame.
    accepted: bool,
}

/// Sleeps until `deadline`: a coarse sleep up to ~1.5 ms before it, then yields until it passes.
fn wait_until(deadline: Instant) {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let left = deadline - now;
        if left > Duration::from_millis(2) {
            thread::sleep(left - Duration::from_micros(1_500));
        } else {
            thread::yield_now();
        }
    }
}

/// The real-time sender: `FRAMES` frames, one per `FRAME`, on absolute deadlines.
/// `send(seq, at_us)` encodes and sends one frame and returns whether the transport took it.
fn spawn_sender(
    epoch: Instant,
    clock: Clock,
    mut send: impl FnMut(u32, u64) -> bool + Send + 'static,
) -> thread::JoinHandle<Vec<Sent>> {
    thread::spawn(move || {
        let start = Instant::now() + Duration::from_millis(20);
        let mut sent = Vec::with_capacity(FRAMES as usize);
        for seq in 0..FRAMES {
            let deadline = start + FRAME * seq;
            wait_until(deadline);
            let at_us = clock();
            let accepted = send(seq, at_us);
            sent.push(Sent {
                deadline_us: us_since(epoch, deadline),
                at_us,
                accepted,
            });
        }
        sent
    })
}

async fn join_sender(h: thread::JoinHandle<Vec<Sent>>) -> Vec<Sent> {
    tokio::task::spawn_blocking(move || h.join().unwrap())
        .await
        .unwrap()
}

/// Everything one run recorded.
struct Raw {
    sent: Vec<Sent>,
    /// `(seq, arrival µs)` in the order the receiver read them.
    arrivals: Vec<(u32, u64)>,
    log: Vec<Logged>,
    /// Sizes of the relay packets that carry one frame.
    frame_len: (usize, usize),
    relay_start_us: u64,
    /// QUIC: the connection survived the whole run.
    same_connection: Option<bool>,
}

async fn run(t: Transport, sc: &Scenario) -> Raw {
    match t {
        Transport::Udp => run_udp(sc).await,
        Transport::QuicFloor => run_quic(sc, Congestion::Floor).await,
        Transport::QuicCubic => run_quic(sc, Congestion::Default).await,
    }
}

fn udp_frame(seq: u32, at_us: u64, out: &mut [u8]) -> usize {
    let h = AudioHeader {
        seq,
        capture_time_us: at_us,
        send_time_us: at_us,
        sample_rate: wire::SAMPLE_RATE,
        samples: SAMPLES as u16,
    };
    encode_audio(&h, &[0i16; SAMPLES], out).unwrap()
}

/// (1) The phase-1 path: `UdpLink` + phase-1 wire format, a blocking receive thread on the PC.
async fn run_udp(sc: &Scenario) -> Raw {
    let epoch = Instant::now();
    let clock = harness_clock(epoch);
    let pc = UdpLink::bind(0).unwrap();
    let relay = Relay::start(addr(pc.local_port().unwrap()), sc.script.clone(), sc.seed);
    let relay_start_us = us_since(epoch, relay.started());

    let stop = Arc::new(AtomicBool::new(false));
    let receiver = {
        let stop = Arc::clone(&stop);
        let clock = Arc::clone(&clock);
        thread::spawn(move || {
            let mut buf = [0u8; wire::MAX_DATAGRAM];
            let mut arrivals = Vec::with_capacity(FRAMES as usize);
            while !stop.load(Ordering::Relaxed) {
                if let Some((n, _)) = pc.recv(&mut buf, Duration::from_millis(50)).unwrap() {
                    let at = clock();
                    if let Ok(Packet::Audio { header, .. }) = wire::decode(&buf[..n]) {
                        arrivals.push((header.seq, at));
                    }
                }
            }
            arrivals
        })
    };

    let phone = UdpLink::bind(0).unwrap();
    let to = relay.addr();
    let mut out = [0u8; wire::MAX_DATAGRAM];
    let sender = spawn_sender(epoch, Arc::clone(&clock), move |seq, at_us| {
        let n = udp_frame(seq, at_us, &mut out);
        phone.send_to(&out[..n], to).is_ok()
    });
    let sent = join_sender(sender).await;
    tokio::time::sleep(DRAIN).await;
    stop.store(true, Ordering::Relaxed);
    let arrivals = tokio::task::spawn_blocking(move || receiver.join().unwrap())
        .await
        .unwrap();
    let len = udp_frame(0, 0, &mut [0u8; wire::MAX_DATAGRAM]);
    let log = relay.log.lock().unwrap().clone();
    Raw {
        sent,
        arrivals,
        log,
        frame_len: (len, len),
        relay_start_us,
        same_connection: None,
    }
}

fn mic_open() -> ModuleOpen {
    ModuleOpen {
        module: ModuleId::Mic as u8,
        sample_rate: 48_000,
        samples_per_frame: SAMPLES as u16,
        codec: CODEC_PCM_I16LE,
    }
}

fn quic_frame(seq: u32, at_us: u64, out: &mut [u8]) -> usize {
    let h = MicHeader {
        seq,
        capture_time_us: at_us,
        send_time_us: at_us,
        codec: CODEC_PCM_I16LE,
        samples: SAMPLES as u16,
    };
    encode_mic(&h, &[0i16; SAMPLES], out).unwrap()
}

async fn open_mic(s: &mut PhoneSession) {
    s.open_mic(mic_open()).await.unwrap();
    loop {
        match tokio::time::timeout(Duration::from_secs(3), s.next_event())
            .await
            .unwrap()
        {
            PhoneEvent::MicState(ModState::Open) => return,
            PhoneEvent::Addresses { .. } => continue,
            other => panic!("expected Open, got {other:?}"),
        }
    }
}

/// (2)/(3) The phase-2 path: the PC's `Server` and a `PhoneEndpoint` session, Mic frames as QUIC
/// datagrams, `congestion` on both sides (the sending side is what matters).
async fn run_quic(sc: &Scenario, congestion: Congestion) -> Raw {
    let epoch = Instant::now();
    let clock = harness_clock(epoch);
    let pc = Identity::generate().unwrap();
    let phone = Identity::generate().unwrap();
    let trust = Arc::new(TrustState::new(trusted(&[&phone])));
    let mut opts = server_options(&pc, trust);
    opts.congestion = congestion;
    opts.clock = Arc::clone(&clock);
    let sink = TestSink::default();
    let (server, _events) = Server::start(opts, Box::new(sink.clone())).unwrap();
    let relay = Relay::start(addr(server.local_port()), sc.script.clone(), sc.seed);
    let relay_start_us = us_since(epoch, relay.started());
    let mut copts = client_options(&phone);
    copts.congestion = congestion;
    copts.clock = Arc::clone(&clock);
    let ep = PhoneEndpoint::bind(copts).unwrap();
    let target = PcTarget {
        fp: pc.fingerprint(),
        majors: None,
    };
    let mut candidates = CandidateSet::new();
    candidates.add(relay.addr(), Source::LastKnown);
    let mut session = ep.connect(&target, &candidates).await.unwrap();
    open_mic(&mut session).await;
    let conn = session.connection();
    let id = conn.stable_id();

    let mut out = [0u8; 1_200];
    let sender = spawn_sender(epoch, Arc::clone(&clock), {
        let conn = conn.clone();
        move |seq, at_us| {
            let n = quic_frame(seq, at_us, &mut out);
            conn.send_datagram(Bytes::copy_from_slice(&out[..n]))
                .is_ok()
        }
    });
    let sent = join_sender(sender).await;
    tokio::time::sleep(DRAIN).await;
    let same_connection = conn.stable_id() == id && conn.close_reason().is_none();

    let arrivals: Vec<(u32, u64)> = sink.get(|r| {
        r.datagrams
            .iter()
            .filter_map(|(d, at)| match datagram::decode(d) {
                Ok(Datagram::MicFrame { header, .. }) => Some((header.seq, *at)),
                _ => None,
            })
            .collect()
    });
    let log = relay.log.lock().unwrap().clone();
    let len = quic_frame(0, 0, &mut [0u8; 1_200]);
    drop(session);
    server.shutdown().await;
    Raw {
        sent,
        arrivals,
        log,
        frame_len: (len, len + QUIC_OVERHEAD_MAX),
        relay_start_us,
        same_connection: Some(same_connection),
    }
}

/// Nearest-rank percentile of sorted values.
/// Panics on no data: an empty sample must never pass a criterion.
fn pct(sorted: &[i64], p: f64) -> i64 {
    assert!(!sorted.is_empty(), "percentile of no data");
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn sorted(mut v: Vec<i64>) -> Vec<i64> {
    v.sort_unstable();
    v
}

/// The metrics of one run (spec §10.5).
#[derive(Debug, Clone)]
struct Metrics {
    sent: u64,
    received: u64,
    added_delay_p50_us: i64,
    added_delay_p99_us: i64,
    /// The same without removing the relay's own timer error (arrival − send − scripted).
    added_delay_with_relay_timer_p50_us: i64,
    added_delay_with_relay_timer_p99_us: i64,
    /// Frames sent that never arrived, minus the ones the relay's script dropped.
    lost_beyond_relay: i64,
    /// Frames the transport took but never put on the wire (quinn's send queue or window).
    send_queue_dropped: i64,
    /// p99 − p1 of the transit time (arrival − send) minus the relay's own lateness: what a
    /// jitter buffer has to absorb.
    spread_us: i64,
    /// The same without removing the relay's timer error.
    spread_with_relay_timer_us: i64,
    /// Clumps: median and max over clumps of the added delay of the first frame sent after
    /// the hold ends.
    first_after_clump_us: Option<i64>,
    first_after_clump_max_us: Option<i64>,
    /// Blackhole: from the link's return to the arrival of the first frame sent after it.
    resume_after_blackhole_ms: Option<f64>,
    same_connection: Option<bool>,
    /// Harness health: sender lateness vs its deadline, relay lateness vs its schedule.
    send_late_p99_us: i64,
    relay_late_p99_us: i64,
}

fn analyse(sc: &Scenario, raw: &Raw) -> Metrics {
    let (lo, hi) = raw.frame_len;
    let frames: Vec<&Logged> = raw
        .log
        .iter()
        .filter(|l| l.len >= lo && l.len <= hi)
        .collect();
    let dropped = frames.iter().filter(|l| l.fate == Fate::Dropped).count() as i64;
    let delivered: Vec<(Duration, Duration)> = frames
        .iter()
        .filter_map(|l| match l.fate {
            Fate::Delivered { scripted, late } => Some((scripted, late)),
            Fate::Dropped => None,
        })
        .collect();
    assert_eq!(
        delivered.len(),
        raw.arrivals.len(),
        "{}: the relay delivered {} frame-sized packets but {} frames were read",
        sc.name,
        delivered.len(),
        raw.arrivals.len()
    );

    let accepted = raw.sent.iter().filter(|s| s.accepted).count() as i64;
    // No vacuous pass: every frame of the run was handed to the transport.
    assert_eq!(
        accepted,
        i64::from(FRAMES),
        "{}: the transport refused frames",
        sc.name
    );
    let mut added_by_seq = HashMap::new();
    let mut added = Vec::with_capacity(raw.arrivals.len());
    let mut gross = Vec::with_capacity(raw.arrivals.len());
    let mut transit = Vec::with_capacity(raw.arrivals.len());
    let mut transit_net = Vec::with_capacity(raw.arrivals.len());
    for (&(seq, at), &(scripted, late)) in raw.arrivals.iter().zip(&delivered) {
        let send = raw.sent[seq as usize].at_us as i64;
        let t = at as i64 - send;
        let g = t - scripted.as_micros() as i64;
        // The relay's own timer error is neither transport's doing.
        let a = g - late.as_micros() as i64;
        transit.push(t);
        transit_net.push(t - late.as_micros() as i64);
        gross.push(g);
        added.push(a);
        added_by_seq.insert(seq, a);
    }
    let added = sorted(added);
    let gross = sorted(gross);
    let transit = sorted(transit);
    let transit_net = sorted(transit_net);

    let (first_after_clump_us, first_after_clump_max_us) = if sc.script.clumps.is_some() {
        let mut firsts = Vec::new();
        for k in 0u64.. {
            let hold_end = raw.relay_start_us
                + k * CLUMP_EVERY.as_micros() as u64
                + CLUMP_HOLD.as_micros() as u64;
            let Some(first) = raw.sent.iter().position(|s| s.at_us >= hold_end) else {
                break;
            };
            if let Some(&a) = added_by_seq.get(&(first as u32)) {
                firsts.push(a);
            }
        }
        let firsts = sorted(firsts);
        assert!(
            firsts.len() >= 25,
            "{}: only {} clumps measured",
            sc.name,
            firsts.len()
        );
        (Some(pct(&firsts, 50.0)), firsts.last().copied())
    } else {
        (None, None)
    };

    let resume_after_blackhole_ms = sc.script.blackholes.first().map(|&(start, len)| {
        let back = raw.relay_start_us + (start + len).as_micros() as u64;
        raw.arrivals
            .iter()
            .filter(|&&(seq, _)| raw.sent[seq as usize].at_us >= back)
            .map(|&(_, at)| at)
            .min()
            .map_or(f64::INFINITY, |at| (at - back) as f64 / 1_000.0)
    });

    let send_late = sorted(
        raw.sent
            .iter()
            .map(|s| s.at_us as i64 - s.deadline_us as i64)
            .collect(),
    );
    let relay_late = sorted(
        delivered
            .iter()
            .map(|&(_, late)| late.as_micros() as i64)
            .collect(),
    );

    Metrics {
        sent: accepted as u64,
        received: raw.arrivals.len() as u64,
        added_delay_p50_us: pct(&added, 50.0),
        added_delay_p99_us: pct(&added, 99.0),
        added_delay_with_relay_timer_p50_us: pct(&gross, 50.0),
        added_delay_with_relay_timer_p99_us: pct(&gross, 99.0),
        lost_beyond_relay: accepted - raw.arrivals.len() as i64 - dropped,
        send_queue_dropped: accepted - frames.len() as i64,
        spread_us: pct(&transit_net, 99.0) - pct(&transit_net, 1.0),
        spread_with_relay_timer_us: pct(&transit, 99.0) - pct(&transit, 1.0),
        first_after_clump_us,
        first_after_clump_max_us,
        resume_after_blackhole_ms,
        same_connection: raw.same_connection,
        send_late_p99_us: pct(&send_late, 99.0),
        relay_late_p99_us: pct(&relay_late, 99.0),
    }
}

fn to_json(m: &Metrics) -> Value {
    json!({
        "added_delay_p50_us": m.added_delay_p50_us,
        "added_delay_p99_us": m.added_delay_p99_us,
        "added_delay_with_relay_timer_p50_us": m.added_delay_with_relay_timer_p50_us,
        "added_delay_with_relay_timer_p99_us": m.added_delay_with_relay_timer_p99_us,
        "lost_beyond_relay": m.lost_beyond_relay,
        "send_queue_dropped": m.send_queue_dropped,
        "spread_us": m.spread_us,
        "spread_with_relay_timer_us": m.spread_with_relay_timer_us,
        "first_after_clump_us": m.first_after_clump_us,
        "first_after_clump_max_us": m.first_after_clump_max_us,
        "resume_after_blackhole_ms": m.resume_after_blackhole_ms,
        "same_connection": m.same_connection,
        "sent": m.sent,
        "received": m.received,
        "send_late_p99_us": m.send_late_p99_us,
        "relay_late_p99_us": m.relay_late_p99_us,
    })
}

/// One §10.5 8a criterion and whether it held.
struct Verdict {
    criterion: &'static str,
    pass: bool,
    detail: String,
}

/// The §10.5 8a pass criteria, verbatim, for (2) against (1).
fn judge(results: &HashMap<(&'static str, Transport), Metrics>) -> Vec<Verdict> {
    let get = |s: &'static str, t: Transport| results.get(&(s, t)).unwrap();
    let mut v = Vec::new();

    let (u, q) = (
        get("clean", Transport::Udp),
        get("clean", Transport::QuicFloor),
    );
    let d50 = q.added_delay_p50_us - u.added_delay_p50_us;
    let d99 = q.added_delay_p99_us - u.added_delay_p99_us;
    v.push(Verdict {
        criterion: "clean: (2) adds <= 1 ms p50 and <= 2 ms p99 over (1)",
        pass: d50 <= 1_000 && d99 <= 2_000,
        detail: format!("p50 {d50:+} us, p99 {d99:+} us"),
    });

    for s in ["loss_1pct", "jitter_5ms_pm3ms"] {
        let (u, q) = (get(s, Transport::Udp), get(s, Transport::QuicFloor));
        let ds = q.spread_us - u.spread_us;
        v.push(Verdict {
            criterion: if s == "loss_1pct" {
                "1 % loss: (2) loses no frame the relay delivered, spread within 1 ms of (1)"
            } else {
                "jitter: (2) loses no frame the relay delivered, spread within 1 ms of (1)"
            },
            pass: q.lost_beyond_relay == 0 && ds <= 1_000,
            detail: format!(
                "lost beyond relay {}, spread {} vs {} us ({ds:+})",
                q.lost_beyond_relay, q.spread_us, u.spread_us
            ),
        });
    }

    let s = "clumps_100ms_every_1s";
    let (u, q) = (get(s, Transport::Udp), get(s, Transport::QuicFloor));
    let (fu, fq) = (
        u.first_after_clump_max_us.unwrap(),
        q.first_after_clump_max_us.unwrap(),
    );
    v.push(Verdict {
        criterion: "clumps: (2) delivers every frame of each clump; first frame after a clump \
                    not later than (1)'s by more than 2 ms (worst clump)",
        pass: q.lost_beyond_relay == 0 && q.send_queue_dropped == 0 && fq - fu <= 2_000,
        detail: format!(
            "lost {}, queue drops {}, worst first after clump {fq} vs {fu} us ({:+})",
            q.lost_beyond_relay,
            q.send_queue_dropped,
            fq - fu
        ),
    });

    let q = get("blackhole_2s_at_10s", Transport::QuicFloor);
    let r = q.resume_after_blackhole_ms.unwrap();
    v.push(Verdict {
        criterion: "blackhole: (2) resumes <= 1 s after the link returns (same connection)",
        pass: r <= 1_000.0 && q.same_connection == Some(true),
        detail: format!(
            "resumed after {r:.1} ms, same connection {:?}",
            q.same_connection
        ),
    });
    v
}

fn print_table(scs: &[Scenario], results: &HashMap<(&'static str, Transport), Metrics>) {
    println!(
        "\n{:<22} {:<11} {:>7} {:>7} {:>6} {:>6} {:>7} {:>9} {:>9} {:>9} {:>7} {:>7}",
        "scenario",
        "transport",
        "p50 us",
        "p99 us",
        "lost",
        "queue",
        "spread",
        "clump us",
        "clump max",
        "resume ms",
        "send99",
        "relay99"
    );
    for sc in scs {
        for t in Transport::ALL {
            let m = &results[&(sc.name, t)];
            let opt = |o: Option<i64>| o.map_or("-".to_string(), |x| x.to_string());
            println!(
                "{:<22} {:<11} {:>7} {:>7} {:>6} {:>6} {:>7} {:>9} {:>9} {:>9} {:>7} {:>7}",
                sc.name,
                t.name(),
                m.added_delay_p50_us,
                m.added_delay_p99_us,
                m.lost_beyond_relay,
                m.send_queue_dropped,
                m.spread_us,
                opt(m.first_after_clump_us),
                opt(m.first_after_clump_max_us),
                m.resume_after_blackhole_ms
                    .map_or("-".to_string(), |r| format!("{r:.1}")),
                m.send_late_p99_us,
                m.relay_late_p99_us,
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "task 8a: ~8 min of real time; run with --run-ignored only"]
async fn compare_transports() {
    let scs = scenarios();
    let mut results = HashMap::new();
    let mut doc = serde_json::Map::new();
    for sc in &scs {
        let mut per = serde_json::Map::new();
        for t in Transport::ALL {
            let raw = run(t, sc).await;
            let m = analyse(sc, &raw);
            println!("{} / {}: {m:?}", sc.name, t.name());
            per.insert(t.name().into(), to_json(&m));
            results.insert((sc.name, t), m);
        }
        doc.insert(sc.name.into(), Value::Object(per));
    }
    print_table(&scs, &results);

    let verdicts = judge(&results);
    println!("\n§10.5 8a, (2) quic_floor vs (1) udp_phase1:");
    for v in &verdicts {
        println!(
            "  {} {} ({})",
            if v.pass { "PASS" } else { "FAIL" },
            v.criterion,
            v.detail
        );
    }
    doc.insert(
        "verdict".into(),
        Value::Array(
            verdicts
                .iter()
                .map(|v| json!({ "criterion": v.criterion, "pass": v.pass, "detail": v.detail }))
                .collect(),
        ),
    );

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/measurements");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("phase2-8a.json");
    std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
    println!("\nwrote {}", path.display());

    assert!(
        verdicts.iter().all(|v| v.pass),
        "a §10.5 8a criterion failed (see above)"
    );
}
