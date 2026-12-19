//! Phase-3 task 8 (spec §7 "End to end", §12 ruling 8): the voice chain in the real receiver
//! path, over the in-process QUIC loopback, with a fake phone and no audio device.
//!
//! The PC's `Server` feeds a test [`MicSink`] that wraps the engine's `NetSide`; a fake phone
//! (`PhoneEndpoint`) sends 60 s of synthetic voice, one 480-sample PCM frame every 10 ms on
//! absolute deadlines, with a 50 ms 500 Hz - 8 kHz chirp every 2 s. A ticker thread stands in
//! for the audio device: every 10 ms it calls `AudioSide::fill` for 480 samples and keeps the
//! output, whose sample `i` plays at `first_tick_us + i / 48 kHz` on the PC clock. With the
//! chain on, a voice thread runs `VoiceStage::run_once` exactly as the desktop does (register
//! the waker, warm up, `run_once` -> `park_timeout(5 ms)`). "Chain off" is `voice: None`.
//!
//! Timing (as in `compare.rs`): one clock for the whole harness (phone and PC), and every
//! frame stamped with its *actual* send time, so the sender's timer error is not counted. There
//! is no relay here (a direct loopback), so there is no relay lateness to subtract. The ticker
//! runs on a grid locked half a frame after the sender's grid, so a frame always reaches the
//! playout midway between two device callbacks: the playout phase is the same in both runs and
//! the chain-on minus chain-off difference is the chain's own.
//!
//! Checks: method A `total` p50 (on - off) <= 12 ms and p99 (on - off) <= 14 ms (spec §6);
//! `lost`, `silence_frames` and `frames_shed` per minute equal within +-1 (concealed frames
//! count as lost); the chirps found with `chirp::detect` at the playout output move by
//! `voice.delay_us` +- 1 ms; `voice.wake` p99 <= 1 ms; `voice.process` p99 <= 1 ms and
//! max <= 3 ms (release build).
//!
//! Ignored in normal runs (~2.5 min of real time, run it in release):
//! `cargo nextest run -p pcphonic-transport --release --test voice_e2e --run-ignored only --no-capture`.
//! Writes `target/measurements/phase3-e2e.json`. No sound: the frames never leave the process.

#![allow(clippy::unwrap_used, clippy::print_stdout)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use bytes::Bytes;
use common::*;
use pcphonic_dsp::voice::{Biquad, Coeffs, ProfileId, VoiceConfig};
use pcphonic_engine::chirp::{chirp, detect};
use pcphonic_engine::{
    AudioSide, NetSide, Percentiles, ReceiverConfig, VoiceStage, VoiceWaker, receiver,
    receiver_with_voice,
};
use pcphonic_proto::datagram::encode_mic;
use pcphonic_proto::{CODEC_PCM_I16LE, MicHeader, ModState, ModuleId, ModuleOpen};
use pcphonic_transport::{
    CandidateSet, Clock, Identity, MicSink, PcTarget, PhoneEndpoint, PhoneEvent, PhoneSession,
    Server, Source, TrustState,
};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const SAMPLES: usize = 480;
const FRAME: Duration = Duration::from_millis(10);
/// 60 s of audio.
const FRAMES: u32 = 6_000;
/// The device callbacks run half a frame after the phone's sends (see the module docs).
const TICK_PHASE: Duration = Duration::from_millis(5);
/// Time between connecting and the first frame: the voice thread is warm, the stream open.
const LEAD: Duration = Duration::from_millis(300);
/// First chirp at 1 s, then one every 2 s: 30 chirps.
const CHIRP_FIRST_S: f64 = 1.0;
const CHIRP_EVERY_S: f64 = 2.0;
const CHIRP_MS: u32 = 50;
const CHIRP_AMP: f32 = 0.5;
/// Chirps start off the frame grid, so they straddle frame boundaries.
const CHIRP_OFFSET_SAMPLES: usize = 123;
/// A chirp is searched for this long after its capture time.
const SEARCH_WINDOW_MS: u64 = 300;
/// Normalized cross-correlation a chirp must reach to count as found.
const DETECT_THRESHOLD: f32 = 0.5;
/// The desktop's receiver settings (`apps/desktop/src/run.rs`, default `--target-frames`).
const CFG: ReceiverConfig = ReceiverConfig {
    frame_len: SAMPLES,
    target_frames: 2,
    capacity_frames: 32,
    correction_interval: 1_000,
};
/// "Chain on": the default profile, clean mode.
const HAND_CLEAN: VoiceConfig = VoiceConfig {
    profile: ProfileId::Hand,
    less_delay: false,
    denoise: true,
};
/// The voice thread's longest sleep without a frame (as the desktop's).
const PARK: Duration = Duration::from_millis(5);

// ---- Input signal ------------------------------------------------------------------------------

/// xorshift64 with a splitmix64-scrambled seed (deterministic input).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Self(z.max(1))
    }

    /// Uniform on [0, 1).
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
}

fn secs(s: f64) -> usize {
    (s * f64::from(RATE)).round() as usize
}

/// Klatt resonator (all-pole, unity gain at DC).
fn resonator(f_hz: f64, bw_hz: f64) -> Coeffs {
    use std::f64::consts::PI;
    let t = 1.0 / f64::from(RATE);
    let c = -(-2.0 * PI * bw_hz * t).exp();
    let b = 2.0 * (-PI * bw_hz * t).exp() * (2.0 * PI * f_hz * t).cos();
    Coeffs {
        b0: 1.0 - b - c,
        b1: 0.0,
        b2: 0.0,
        a1: -b,
        a2: -c,
    }
}

/// Vowel formants (F1, F2, F3), Hz.
const VOWELS: [[f64; 3]; 5] = [
    [730.0, 1090.0, 2440.0],
    [530.0, 1840.0, 2480.0],
    [270.0, 2290.0, 3010.0],
    [570.0, 840.0, 2410.0],
    [300.0, 870.0, 2240.0],
];
const FORMANT_BW: [f64; 3] = [80.0, 100.0, 140.0];

/// `n` samples of synthetic voice at about -20 dBFS RMS: phrases of 3-6 syllables (120-280 ms,
/// one vowel each) and 0.4-0.9 s pauses; a glottal pulse train at a jittered 100-190 Hz pitch
/// through three formant resonators.
fn synth_voice(n: usize, seed: u64) -> Vec<f32> {
    use std::f64::consts::PI;
    let mut rng = Rng::new(seed);
    let mut env = vec![0.0f64; n];
    let mut vowel = vec![0usize; n];
    let mut pitch = vec![150.0f64; n];
    let (attack, release) = (secs(0.025), secs(0.040));
    let mut t = secs(0.3);
    'phrases: while t < n {
        let syllables = 3 + (rng.unit() * 4.0) as usize;
        let f0 = rng.range(100.0, 190.0);
        for _ in 0..syllables {
            let len = secs(rng.range(0.12, 0.28));
            let v = (rng.unit() * VOWELS.len() as f64) as usize % VOWELS.len();
            for i in 0..len {
                let at = t + i;
                if at >= n {
                    break 'phrases;
                }
                env[at] = if i < attack {
                    0.5 * (1.0 - (PI * i as f64 / attack as f64).cos())
                } else if i + release > len {
                    0.5 * (1.0 - (PI * (len - i) as f64 / release as f64).cos())
                } else {
                    1.0
                };
                vowel[at] = v;
                pitch[at] = f0;
            }
            t += len + secs(rng.range(0.02, 0.06));
        }
        t += secs(rng.range(0.4, 0.9));
    }

    let mut formants: Vec<Biquad> = (0..3)
        .map(|k| Biquad::new(resonator(VOWELS[0][k], FORMANT_BW[k])))
        .collect();
    let mut current = 0usize;
    let (mut pos, mut period, mut prev) = (0usize, 0usize, 0.0f64);
    let mut out = vec![0.0f32; n];
    for i in 0..n {
        if pos >= period {
            let f0 = (pitch[i] * (1.0 + 0.01 * rng.range(-1.0, 1.0))).clamp(90.0, 220.0);
            period = (f64::from(RATE) / f0).round() as usize;
            pos = 0;
        }
        let (tp, tn, p) = (0.40 * period as f64, 0.16 * period as f64, pos as f64);
        let g = if p < tp {
            0.5 * (1.0 - (PI * p / tp).cos())
        } else if p < tp + tn {
            (PI * (p - tp) / (2.0 * tn)).cos()
        } else {
            0.0
        } + 0.02 * rng.range(-1.0, 1.0);
        let mut s = (g - prev) as f32;
        prev = g;
        pos += 1;
        if vowel[i] != current && env[i] > 0.0 {
            current = vowel[i];
            for (k, f) in formants.iter_mut().enumerate() {
                f.ramp_to(resonator(VOWELS[current][k], FORMANT_BW[k]), 480);
            }
        }
        for f in &mut formants {
            s = f.process(s);
        }
        out[i] = (f64::from(s) * env[i]) as f32;
    }
    let rms = (out.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / n as f64).sqrt();
    let gain = (0.1 / rms.max(1e-12)) as f32;
    for x in &mut out {
        *x *= gain;
    }
    out
}

/// The phone's microphone: 60 s of synthetic voice with the chirps added. Returns the PCM and
/// the sample index where each chirp starts.
fn input_signal() -> (Vec<i16>, Vec<f32>, Vec<usize>) {
    let n = FRAMES as usize * SAMPLES;
    let mut x = synth_voice(n, 0x8E2E);
    let c = chirp(RATE, 500.0, 8_000.0, CHIRP_MS);
    let mut starts = Vec::new();
    let mut at_s = CHIRP_FIRST_S;
    while secs(at_s) + c.len() + secs(0.5) < n {
        let start = secs(at_s) + CHIRP_OFFSET_SAMPLES;
        for (d, &s) in x[start..start + c.len()].iter_mut().zip(&c) {
            *d += s * CHIRP_AMP;
        }
        starts.push(start);
        at_s += CHIRP_EVERY_S;
    }
    let pcm = x
        .iter()
        .map(|&s| (s * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16)
        .collect();
    (pcm, c, starts)
}

// ---- Harness -----------------------------------------------------------------------------------

/// Microseconds since `epoch`: the one clock of the whole harness (phone and PC).
fn harness_clock(epoch: Instant) -> Clock {
    Arc::new(move || u64::try_from(epoch.elapsed().as_micros()).unwrap())
}

fn us_since(epoch: Instant, t: Instant) -> u64 {
    u64::try_from(t.saturating_duration_since(epoch).as_micros()).unwrap()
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

/// The PC's network half behind the server, as the desktop's `EngineSink` minus its UI state.
struct EngineSink {
    net: NetSide,
    accepted: Arc<AtomicBool>,
}

impl MicSink for EngineSink {
    fn stream_started(&mut self, open: &ModuleOpen) {
        let ok = self.net.start_stream(open);
        self.accepted.store(ok, Ordering::Relaxed);
    }

    fn on_datagram(&mut self, dg: &[u8], arrival_us: u64) {
        self.net.on_quic_datagram(dg, arrival_us);
    }

    fn make_clock_ping(&mut self, now_us: u64, out: &mut [u8]) -> usize {
        self.net.make_quic_ping(now_us, out)
    }

    fn stream_ended(&mut self) {
        self.net.stop_stream();
    }
}

/// The desktop's voice thread (`apps/desktop/src/voice.rs`) without the priority request.
fn spawn_voice_thread(
    mut stage: VoiceStage,
    waker: Arc<VoiceWaker>,
    clock: Clock,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(1);
    let h = thread::Builder::new()
        .name("pcphonic-voice".into())
        .spawn(move || {
            waker.set(thread::current());
            stage.warm_up();
            ready_tx.send(()).unwrap();
            while !stop.load(Ordering::Relaxed) {
                stage.run_once(clock());
                thread::park_timeout(PARK);
            }
        })
        .unwrap();
    ready_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    h
}

fn mic_open() -> ModuleOpen {
    ModuleOpen {
        module: ModuleId::Mic as u8,
        sample_rate: RATE,
        samples_per_frame: SAMPLES as u16,
        codec: CODEC_PCM_I16LE,
    }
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

/// What the device stand-in played.
struct Played {
    /// PC time of output sample 0 (µs).
    first_us: u64,
    samples: Vec<i16>,
    /// Ticker lateness vs its grid, p99 (µs): harness health.
    late_p99_us: i64,
}

/// The audio device: `FRAMES` callbacks of 480 samples on the grid `first + k * 10 ms`, each
/// told it starts playing at its grid time (a steady device clock), output latency 0.
fn spawn_ticker(
    epoch: Instant,
    first: Instant,
    mut audio: AudioSide,
) -> thread::JoinHandle<Played> {
    thread::spawn(move || {
        let mut samples = Vec::with_capacity(FRAMES as usize * SAMPLES);
        let mut late = Vec::with_capacity(FRAMES as usize);
        let mut buf = [0i16; SAMPLES];
        for k in 0..FRAMES {
            let deadline = first + FRAME * k;
            wait_until(deadline);
            let grid_us = us_since(epoch, deadline);
            late.push(us_since(epoch, Instant::now()) as i64 - grid_us as i64);
            audio.fill(&mut buf, grid_us, 0);
            samples.extend_from_slice(&buf);
        }
        Played {
            first_us: us_since(epoch, first),
            samples,
            late_p99_us: pct(&sorted(late), 99.0),
        }
    })
}

/// The phone: frame `seq` of `pcm` sent at `start + seq * 10 ms`, stamped with the actual send
/// time (capture = send, as in `compare.rs`). Returns the actual send times (µs).
fn spawn_sender(
    start: Instant,
    clock: Clock,
    pcm: Arc<Vec<i16>>,
    conn: quinn::Connection,
) -> thread::JoinHandle<(Vec<u64>, u32)> {
    thread::spawn(move || {
        let mut sent = Vec::with_capacity(FRAMES as usize);
        let mut refused = 0;
        let mut out = [0u8; 1_200];
        for seq in 0..FRAMES {
            wait_until(start + FRAME * seq);
            let at_us = clock();
            let h = MicHeader {
                seq,
                capture_time_us: at_us,
                send_time_us: at_us,
                codec: CODEC_PCM_I16LE,
                samples: SAMPLES as u16,
            };
            let from = seq as usize * SAMPLES;
            let n = encode_mic(&h, &pcm[from..from + SAMPLES], &mut out).unwrap();
            if conn
                .send_datagram(Bytes::copy_from_slice(&out[..n]))
                .is_err()
            {
                refused += 1;
            }
            sent.push(at_us);
        }
        (sent, refused)
    })
}

async fn join<T: Send + 'static>(h: thread::JoinHandle<T>) -> T {
    tokio::task::spawn_blocking(move || h.join().unwrap())
        .await
        .unwrap()
}

/// Everything one run measured.
struct Run {
    name: &'static str,
    total: Percentiles,
    received: u64,
    lost: u64,
    silence_frames: u64,
    frames_shed: u64,
    late: u64,
    ring_full: u64,
    voice_ring_full: u64,
    voice_concealed: u64,
    voice_late: u64,
    voice_gap_resets: u64,
    voice_restarts: u64,
    voice_delay_us: u64,
    wake: Percentiles,
    process: Percentiles,
    /// Content latency of each chirp found (capture -> playout output), µs.
    chirp_latency_us: Vec<f64>,
    chirps_expected: usize,
    chirp_ncc_min: f64,
    send_late_p99_us: i64,
    tick_late_p99_us: i64,
    refused: u32,
}

fn pct(sorted: &[i64], p: f64) -> i64 {
    assert!(!sorted.is_empty(), "percentile of no data");
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn sorted(mut v: Vec<i64>) -> Vec<i64> {
    v.sort_unstable();
    v
}

fn ncc(reference: &[f32], window: &[f32]) -> f64 {
    let dot: f64 = reference
        .iter()
        .zip(window)
        .map(|(&a, &b)| f64::from(a) * f64::from(b))
        .sum();
    let e = |x: &[f32]| x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>();
    (dot / (e(reference) * e(window)).sqrt()).abs()
}

/// Finds every chirp in the playout output. Chirp `i` starts at input sample `starts[i]`; it is
/// searched in the output between its capture time and `SEARCH_WINDOW_MS` later. Returns the
/// content latency of each one found (output time − capture time, µs) and the lowest NCC.
fn find_chirps(
    reference: &[f32],
    starts: &[usize],
    sent: &[u64],
    played: &Played,
) -> (Vec<f64>, f64) {
    let out: Vec<f32> = played
        .samples
        .iter()
        .map(|&s| f32::from(s) / 32_768.0)
        .collect();
    let us_per_sample = 1e6 / f64::from(RATE);
    let mut latencies = Vec::new();
    let mut ncc_min = f64::INFINITY;
    for &start in starts {
        let (frame, off) = (start / SAMPLES, start % SAMPLES);
        let capture_us = sent[frame] as f64 + off as f64 * us_per_sample;
        let lo = ((capture_us - played.first_us as f64) / us_per_sample).max(0.0) as usize;
        let hi = (lo + (SEARCH_WINDOW_MS as usize * RATE as usize / 1_000) + reference.len())
            .min(out.len());
        if hi <= lo {
            continue;
        }
        let Some(at) = detect(reference, &out[lo..hi], DETECT_THRESHOLD) else {
            continue;
        };
        let p = lo + at;
        ncc_min = ncc_min.min(ncc(reference, &out[p..p + reference.len()]));
        let played_us = played.first_us as f64 + p as f64 * us_per_sample;
        latencies.push(played_us - capture_us);
    }
    (latencies, ncc_min)
}

/// One 60 s run: `voice` = `None` is "chain off".
async fn run(
    name: &'static str,
    voice: Option<VoiceConfig>,
    pcm: Arc<Vec<i16>>,
    reference: &[f32],
    starts: &[usize],
) -> Run {
    let epoch = Instant::now();
    let clock = harness_clock(epoch);
    let (net, audio, stats, voice_parts) = match voice {
        None => {
            let (net, audio, stats) = receiver(CFG);
            (net, audio, stats, None)
        }
        Some(v) => {
            let p = receiver_with_voice(CFG, v);
            (p.net, p.audio, p.stats, Some((p.voice, p.waker)))
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let voice_thread = voice_parts.map(|(stage, waker)| {
        spawn_voice_thread(stage, waker, Arc::clone(&clock), Arc::clone(&stop))
    });

    let pc = Identity::generate().unwrap();
    let phone = Identity::generate().unwrap();
    let trust = Arc::new(TrustState::new(trusted(&[&phone])));
    let mut opts = server_options(&pc, trust);
    opts.clock = Arc::clone(&clock);
    let accepted = Arc::new(AtomicBool::new(false));
    let sink = EngineSink {
        net,
        accepted: Arc::clone(&accepted),
    };
    let (server, _events) = Server::start(opts, Box::new(sink)).unwrap();
    let mut copts = client_options(&phone);
    copts.clock = Arc::clone(&clock);
    let ep = PhoneEndpoint::bind(copts).unwrap();
    let target = PcTarget {
        fp: pc.fingerprint(),
        majors: None,
    };
    let mut candidates = CandidateSet::new();
    candidates.add(addr(server.local_port()), Source::LastKnown);
    let mut session = ep.connect(&target, &candidates).await.unwrap();
    open_mic(&mut session).await;
    assert!(
        eventually(Duration::from_secs(2), || accepted.load(Ordering::Relaxed)).await,
        "{name}: the receiver refused the stream"
    );
    let conn = session.connection();

    let start = Instant::now() + LEAD;
    let ticker = spawn_ticker(epoch, start + TICK_PHASE, audio);
    let sender = spawn_sender(start, Arc::clone(&clock), pcm, conn.clone());
    let (sent, refused) = join(sender).await;
    let played = join(ticker).await;

    // Counters at the last device callback: the stream was still flowing (no tail underruns).
    let v = &stats.voice;
    let load = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
    let mut r = Run {
        name,
        total: stats.total.snapshot(),
        received: load(&stats.received),
        lost: load(&stats.lost),
        silence_frames: load(&stats.silence_frames),
        frames_shed: load(&stats.frames_shed),
        late: load(&stats.late),
        ring_full: load(&stats.ring_full),
        voice_ring_full: load(&v.ring_full),
        voice_concealed: load(&v.concealed),
        voice_late: load(&v.late),
        voice_gap_resets: load(&v.gap_resets),
        voice_restarts: load(&v.restarts),
        voice_delay_us: load(&v.delay_us),
        wake: v.wake.snapshot(),
        process: v.process.take(),
        chirp_latency_us: Vec::new(),
        chirps_expected: starts.len(),
        chirp_ncc_min: 0.0,
        send_late_p99_us: pct(
            &sorted(
                sent.iter()
                    .enumerate()
                    .map(|(k, &at)| at as i64 - us_since(epoch, start + FRAME * k as u32) as i64)
                    .collect(),
            ),
            99.0,
        ),
        tick_late_p99_us: played.late_p99_us,
        refused,
    };

    stop.store(true, Ordering::Relaxed);
    if let Some(h) = voice_thread {
        join(h).await;
    }
    drop(session);
    server.shutdown().await;
    drop(stats);

    let (lat, ncc_min) = find_chirps(reference, starts, &sent, &played);
    r.chirp_latency_us = lat;
    r.chirp_ncc_min = ncc_min;
    r
}

fn mean(x: &[f64]) -> f64 {
    // NaN for no data (printed as such); the chirp-count assertions catch it.
    x.iter().sum::<f64>() / x.len() as f64
}

/// Per minute of audio (the run is `FRAMES` frames of 10 ms).
fn per_minute(count: u64) -> f64 {
    count as f64 * 6_000.0 / f64::from(FRAMES)
}

fn to_json(r: &Run) -> Value {
    let p = |x: &Percentiles| json!({ "count": x.count, "p50_us": x.p50_us, "p99_us": x.p99_us, "max_us": x.max_us });
    json!({
        "total": p(&r.total),
        "received": r.received,
        "lost": r.lost,
        "silence_frames": r.silence_frames,
        "frames_shed": r.frames_shed,
        "late": r.late,
        "ring_full": r.ring_full,
        "voice_ring_full": r.voice_ring_full,
        "voice_concealed": r.voice_concealed,
        "voice_late": r.voice_late,
        "voice_gap_resets": r.voice_gap_resets,
        "voice_restarts": r.voice_restarts,
        "voice_delay_us": r.voice_delay_us,
        "voice_wake": p(&r.wake),
        "voice_process": p(&r.process),
        "chirps_found": r.chirp_latency_us.len(),
        "chirps_expected": r.chirps_expected,
        "chirp_latency_mean_us": mean(&r.chirp_latency_us),
        "chirp_ncc_min": r.chirp_ncc_min,
        "send_late_p99_us": r.send_late_p99_us,
        "tick_late_p99_us": r.tick_late_p99_us,
        "refused": r.refused,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "phase-3 task 8: ~2.5 min of real time; run in release with --run-ignored only"]
async fn voice_chain_on_vs_off() {
    let (pcm, reference, starts) = input_signal();
    assert_eq!(starts.len(), 30, "the input carries 30 chirps");
    let pcm = Arc::new(pcm);

    let off = run("chain_off", None, Arc::clone(&pcm), &reference, &starts).await;
    let on = run("chain_on", Some(HAND_CLEAN), pcm, &reference, &starts).await;

    let d50 = on.total.p50_us as i64 - off.total.p50_us as i64;
    let d99 = on.total.p99_us as i64 - off.total.p99_us as i64;
    let chirp_diff = mean(&on.chirp_latency_us) - mean(&off.chirp_latency_us);
    let delay = on.voice_delay_us as f64;
    let counters = |r: &Run| {
        (
            per_minute(r.lost),
            per_minute(r.silence_frames),
            per_minute(r.frames_shed),
        )
    };
    let (c_off, c_on) = (counters(&off), counters(&on));

    for r in [&off, &on] {
        println!(
            "{:<9} total p50 {:>6} p99 {:>6} us (n {}) | lost {} silence {} shed {} late {} \
             ring_full {}/{} | concealed {} voice_late {} gap_resets {} restarts {} | wake p99 \
             {} us | process p99 {} max {} us | chirps {}/{} mean {:.0} us ncc_min {:.3} | \
             send99 {} tick99 {} us",
            r.name,
            r.total.p50_us,
            r.total.p99_us,
            r.total.count,
            r.lost,
            r.silence_frames,
            r.frames_shed,
            r.late,
            r.ring_full,
            r.voice_ring_full,
            r.voice_concealed,
            r.voice_late,
            r.voice_gap_resets,
            r.voice_restarts,
            r.wake.p99_us,
            r.process.p99_us,
            r.process.max_us,
            r.chirp_latency_us.len(),
            r.chirps_expected,
            mean(&r.chirp_latency_us),
            r.chirp_ncc_min,
            r.send_late_p99_us,
            r.tick_late_p99_us,
        );
    }
    println!(
        "on - off: total p50 {d50:+} us, p99 {d99:+} us; chirp {chirp_diff:+.0} us vs voice \
         delay {delay:.0} us; per minute lost {:+.1} silence {:+.1} shed {:+.1}",
        c_on.0 - c_off.0,
        c_on.1 - c_off.1,
        c_on.2 - c_off.2
    );

    let doc = json!({
        "chain_off": to_json(&off),
        "chain_on": to_json(&on),
        "on_minus_off": {
            "total_p50_us": d50,
            "total_p99_us": d99,
            "chirp_mean_us": chirp_diff,
            "voice_delay_us": on.voice_delay_us,
            "lost_per_min": c_on.0 - c_off.0,
            "silence_frames_per_min": c_on.1 - c_off.1,
            "frames_shed_per_min": c_on.2 - c_off.2,
        },
        "release": !cfg!(debug_assertions),
    });
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/measurements");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("phase3-e2e.json");
    std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
    println!("wrote {}", path.display());

    // No vacuous pass: every frame went out and arrived, both runs measured, chirps found.
    for r in [&off, &on] {
        assert_eq!(r.refused, 0, "{}: the transport refused frames", r.name);
        assert_eq!(r.received, u64::from(FRAMES), "{}: frames received", r.name);
        assert!(
            r.total.count >= u64::from(FRAMES) * 9 / 10,
            "{}: only {} frames measured by method A",
            r.name,
            r.total.count
        );
        assert_eq!(
            r.chirp_latency_us.len(),
            r.chirps_expected,
            "{}: chirps found at the playout output",
            r.name
        );
    }
    assert_eq!(off.voice_delay_us, 0);
    assert!(on.voice_delay_us > 0, "chain on publishes its delay");
    assert!(
        on.process.count >= u64::from(FRAMES),
        "the chain processed {} frames",
        on.process.count
    );
    assert!(
        on.wake.count >= u64::from(FRAMES),
        "wake-ups measured: {}",
        on.wake.count
    );

    // Spec §6: chain on - chain off.
    assert!(d50 <= 12_000, "total p50 on - off {d50} us > 12 ms");
    assert!(d99 <= 14_000, "total p99 on - off {d99} us > 14 ms");
    // Spec §7: the counters do not move (±1 per minute; concealed frames are in `lost`).
    for (what, a, b) in [
        ("lost", c_off.0, c_on.0),
        ("silence_frames", c_off.1, c_on.1),
        ("frames_shed", c_off.2, c_on.2),
    ] {
        assert!((b - a).abs() <= 1.0, "{what} per minute: off {a}, on {b}");
    }
    // Spec §7 / §12 ruling 8: the content moved by the chain's published delay.
    assert!(
        (chirp_diff - delay).abs() <= 1_000.0,
        "chirp moved {chirp_diff:.0} us, the chain reports {delay:.0} us"
    );
    // Spec §6 / §2.b: the voice thread wakes in time.
    assert!(
        on.wake.p99_us <= 1_000,
        "voice wake-up p99 {} us > 1 ms",
        on.wake.p99_us
    );
    // Spec §6: chain compute, release build on the dev PC.
    if cfg!(debug_assertions) {
        println!("debug build: the chain-compute bounds apply to release builds only");
    } else {
        assert!(
            on.process.p99_us <= 1_000 && on.process.max_us <= 3_000,
            "voice process p99 {} us, max {} us (bounds 1 ms / 3 ms)",
            on.process.p99_us,
            on.process.max_us
        );
    }
}
