//! Hidden `pcphonic-desktop soak`: experiment E1 (spec phase 3 §6).
//!
//! The real [`Renderer`](crate::run::Renderer) plays into "CABLE Input" exactly as `run` does
//! (same jitter buffer, playout and output stream), fed in-process by a fake phone: a thread
//! that pushes a 440 Hz sine through `NetSide` every 10 ms on the PC clock, with the clock offset
//! set to 0. "CABLE Output" is recorded at the same time and scanned for discontinuities: each
//! break is placed and classified, next to the output-callback intervals and the capture
//! timestamps, so its origin can be narrowed down. Only the two VB-CABLE endpoints
//! are opened (never the speakers), and no VB-CABLE driver setting is touched.
//!
//! The voice chain is not in the path (`voice: None`): its noise removal treats a steady tone as
//! noise. E1 is about the output side only.
//!
//! The audio callbacks are the existing ones (`Renderer`, `measure::Recorder`): real-time safe.
//! The fake phone and the scan run on ordinary threads.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, bail};
use cpal::traits::StreamTrait as _;
use pcphonic_engine::{NetEvent, NetSide, ReceiverConfig, Stats, receiver};
use pcphonic_proto::wire::{AudioHeader, MAX_DATAGRAM, SAMPLE_RATE, encode_audio};
use rtrb::RingBuffer;

use crate::cli::SoakArgs;
use crate::clock::{self, PcClock};
use crate::devices;
use crate::health::StreamHealth;
use crate::instance::InstanceLock;
use crate::listeners;
use crate::measure::{self, Block, Recorder};
use crate::paths::DataDir;
use crate::report;
use crate::run::{self, CAPACITY_FRAMES, CORRECTION_INTERVAL, FRAME_LEN};

/// The test tone: 440 Hz at half scale.
const TONE_HZ: f64 = 440.0;
const TONE_PEAK: f64 = 0.5;
/// 440 Hz repeats exactly every 1 200 samples at 48 kHz (11 cycles): the phase is computed from
/// the sample index modulo this, so it never loses precision over hours.
const TONE_PERIOD_SAMPLES: u64 = 1_200;
/// A step larger than this times the sine's own largest step is a discontinuity (spec §7 "Clicks").
const STEP_FACTOR: f32 = 1.5;
/// Samples at or below this fraction of the peak, [`FLAT_RUN`] in a row, are silence where the
/// tone should be (a 440 Hz sine is that close to zero for at most one sample per crossing).
const FLAT_LEVEL: f32 = 0.01;
/// 0.5 ms.
const FLAT_RUN: usize = 24;
/// Events closer together than one frame (10 ms) are one dropout.
const MERGE_SAMPLES: usize = 480;
/// Recording skipped after the tone first appears: the playout's start and the first callbacks.
const SETTLE_SAMPLES: usize = SAMPLE_RATE as usize * 2;
/// The tone counts as present above this level.
const ONSET_LEVEL: f32 = 0.05;
/// Recording ring: 10 s.
const RING_SAMPLES: usize = SAMPLE_RATE as usize * 10;
const RING_BLOCKS: usize = 4_096;
const POLL: Duration = Duration::from_millis(20);
const NO_INPUT_TIMEOUT: Duration = Duration::from_secs(3);
const PROGRESS_EVERY: Duration = Duration::from_secs(60);
/// The fake phone sleeps until this long before each deadline, then yields until it.
const SPIN: Duration = Duration::from_millis(1);

/// Counts discontinuities in a recorded sine, streaming: a sample step above
/// [`STEP_FACTOR`] × the sine's largest step, or a stretch of [`FLAT_RUN`] near-silent samples,
/// starts one; events within [`MERGE_SAMPLES`] of the previous one (or inside one silent stretch)
/// belong to it.
///
/// Each break is kept with its position (samples since the scan started) and its kind, decided
/// over the [`CLASSIFY_SAMPLES`] after it starts. Separately, a change of the tone's level by more
/// than [`LEVEL_TOLERANCE`] over a 10 ms block without a break (a fade: Windows ducking, a volume
/// change) is kept as a level shift; it is not a break.
#[derive(Debug, Clone)]
pub struct Discontinuities {
    peak: f32,
    threshold: f32,
    flat_level: f32,
    last: Option<f32>,
    flat: usize,
    hold: usize,
    count: u64,
    pos: u64,
    open: Option<Open>,
    breaks: Vec<Break>,
    block_peak: f32,
    block_left: usize,
    block_had_event: bool,
    /// Peak of the last 10 ms block without an event: the level a break is judged against.
    level: f32,
    shifted: bool,
    level_shifts: Vec<u64>,
}

/// What a break looks like in the recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakKind {
    /// The tone stopped (silence where it should be).
    Gap,
    /// A jump inside the tone at its normal level (samples missing or repeated).
    Step,
    /// A sudden change of the tone's level.
    LevelJump,
}

impl BreakKind {
    fn name(self) -> &'static str {
        match self {
            Self::Gap => "gap",
            Self::Step => "step",
            Self::LevelJump => "level_jump",
        }
    }
}

/// One break: where it started (samples since the scan started) and its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Break {
    pub at: u64,
    pub kind: BreakKind,
}

/// A break whose kind is still being decided.
#[derive(Debug, Clone, Copy)]
struct Open {
    at: u64,
    gap: bool,
    /// The tone's level just before the break.
    before: f32,
    peak: f32,
    left: usize,
}

/// Samples after a break's start over which its kind is decided (two periods of the tone).
const CLASSIFY_SAMPLES: usize = 240;
/// A level more than this fraction away from the reference peak is a different level.
const LEVEL_TOLERANCE: f32 = 0.2;
/// Whether `level` is more than [`LEVEL_TOLERANCE`] away from `reference`.
fn differs(level: f32, reference: f32) -> bool {
    reference > 0.0 && (level / reference - 1.0).abs() > LEVEL_TOLERANCE
}

/// At most this many breaks and level shifts are kept (the counts go on).
const MAX_KEPT: usize = 10_000;

impl Discontinuities {
    /// For a sine of `freq_hz` at `rate` Hz whose recorded peak is `peak`.
    pub fn new(peak: f32, freq_hz: f64, rate: u32) -> Self {
        let max_step =
            2.0 * f64::from(peak) * (std::f64::consts::PI * freq_hz / f64::from(rate.max(1))).sin();
        Self {
            peak,
            threshold: STEP_FACTOR * max_step as f32,
            flat_level: FLAT_LEVEL * peak,
            last: None,
            flat: 0,
            hold: 0,
            count: 0,
            pos: 0,
            open: None,
            breaks: Vec::new(),
            block_peak: 0.0,
            block_left: MERGE_SAMPLES,
            block_had_event: false,
            level: peak,
            shifted: false,
            level_shifts: Vec::new(),
        }
    }

    fn off_level(&self, peak: f32) -> bool {
        differs(peak, self.peak)
    }

    pub fn push(&mut self, samples: &[f32]) {
        for &x in samples {
            let step = self
                .last
                .is_some_and(|prev| (x - prev).abs() > self.threshold);
            let mut flat_event = false;
            if x.abs() <= self.flat_level {
                self.flat += 1;
                // The whole silent stretch keeps the event open, however long it is.
                flat_event = self.flat >= FLAT_RUN;
            } else {
                self.flat = 0;
            }
            self.hold = self.hold.saturating_sub(1);
            if step || flat_event {
                self.block_had_event = true;
                if self.hold == 0 {
                    self.count += 1;
                    self.open = Some(Open {
                        at: self.pos,
                        gap: false,
                        before: self.level,
                        peak: 0.0,
                        left: CLASSIFY_SAMPLES,
                    });
                }
                if flat_event && let Some(o) = &mut self.open {
                    o.gap = true;
                }
                self.hold = MERGE_SAMPLES;
            }
            if let Some(o) = &mut self.open {
                o.peak = o.peak.max(x.abs());
                o.left -= 1;
                if o.left == 0 {
                    self.close();
                }
            }
            self.block_peak = self.block_peak.max(x.abs());
            self.block_left -= 1;
            if self.block_left == 0 {
                if !self.block_had_event && self.open.is_none() {
                    self.level = self.block_peak;
                    let off = self.off_level(self.block_peak);
                    if off && !self.shifted {
                        self.shifted = true;
                        if self.level_shifts.len() < MAX_KEPT {
                            self.level_shifts.push(self.pos + 1 - MERGE_SAMPLES as u64);
                        }
                    } else if !off {
                        self.shifted = false;
                    }
                }
                self.block_peak = 0.0;
                self.block_left = MERGE_SAMPLES;
                self.block_had_event = false;
            }
            self.last = Some(x);
            self.pos += 1;
        }
    }

    /// Decides the kind of the open break (if any) from what followed it.
    fn close(&mut self) {
        let Some(o) = self.open.take() else {
            return;
        };
        let kind = if o.gap {
            BreakKind::Gap
        } else if differs(o.peak, o.before) {
            BreakKind::LevelJump
        } else {
            BreakKind::Step
        };
        // Whatever level the break left is accounted for by the break itself.
        self.shifted = self.off_level(o.peak);
        if self.breaks.len() < MAX_KEPT {
            self.breaks.push(Break { at: o.at, kind });
        }
    }

    /// End of the recording: a break still being classified is decided from what there is.
    pub fn finish(&mut self) {
        self.close();
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    /// The breaks whose kind is decided (a break in its last [`CLASSIFY_SAMPLES`] is not yet).
    pub fn breaks(&self) -> &[Break] {
        &self.breaks
    }

    /// Where the tone's level changed without a break (block start, samples since the scan began).
    pub fn level_shifts(&self) -> &[u64] {
        &self.level_shifts
    }
}

/// Underruns in a whole recorded sine of `freq_hz` (judged on its own peak). The soak itself
/// streams through [`Discontinuities`]; this is the whole-buffer form its tests use.
#[cfg(test)]
pub fn count_discontinuities(samples: &[f32], freq_hz: f64, rate: u32) -> u64 {
    let peak = samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if peak == 0.0 {
        return 0;
    }
    let mut d = Discontinuities::new(peak, freq_hz, rate);
    d.push(samples);
    d.count()
}

/// Two capture blocks whose timestamps differ from their sample distance by more than this are
/// a jump in the capture stream (a hole or a clock step WASAPI did not flag).
const CAPTURE_JUMP_US: u64 = 2_000;

/// Capture-side timing over the blocks that start at or after a sample index.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CaptureTiming {
    /// Sample index of each block whose timestamp jumped.
    pub jumps_at: Vec<u64>,
    /// Largest difference between a block's timestamp step and its sample distance.
    pub max_deviation_us: u64,
}

/// Checks each block's timestamp against the previous block's plus the samples between them.
pub fn capture_timing(blocks: &[Block], from: u64) -> CaptureTiming {
    let mut t = CaptureTiming::default();
    for pair in blocks.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b.index < from || b.index <= a.index {
            continue;
        }
        let expected = clock::frames_us(b.index - a.index, SAMPLE_RATE);
        let dev = b.capture_us.abs_diff(a.capture_us + expected);
        t.max_deviation_us = t.max_deviation_us.max(dev);
        if dev > CAPTURE_JUMP_US {
            t.jumps_at.push(b.index);
        }
    }
    t
}

/// A break is looked up against long output callbacks up to this long before it: the tone goes
/// through the output's own buffer and VB-CABLE before it is recorded (about 110 ms here).
const LONG_CALLBACK_WINDOW_US: u64 = 500_000;

/// Milliseconds from the latest long output callback at or before `t_us` (within
/// [`LONG_CALLBACK_WINDOW_US`]) to `t_us`.
pub fn after_long_ms(long_at_us: &[u64], t_us: u64) -> Option<f64> {
    long_at_us
        .iter()
        .filter(|&&at| at <= t_us && t_us - at <= LONG_CALLBACK_WINDOW_US)
        .max()
        .map(|&at| (t_us - at) as f64 / 1000.0)
}

/// PC time of recorded sample `index`, from the block that starts at or before it.
pub fn time_at(blocks: &[Block], index: u64) -> Option<u64> {
    let k = blocks.partition_point(|b| b.index <= index);
    let b = blocks.get(k.checked_sub(1)?)?;
    Some(b.capture_us + clock::frames_us(index - b.index, SAMPLE_RATE))
}

/// Sample `k` of the test tone as `i16`.
fn tone_sample(k: u64) -> i16 {
    let phase = (k % TONE_PERIOD_SAMPLES) as f64 / f64::from(SAMPLE_RATE);
    let v = TONE_PEAK * (2.0 * std::f64::consts::PI * TONE_HZ * phase).sin();
    (v * f64::from(i16::MAX)).round() as i16
}

/// How punctual the fake phone was.
#[derive(Debug, Default, Clone, Copy)]
struct PhoneReport {
    frames: u64,
    late_max_us: u64,
    /// Frames sent more than 1 ms after their deadline.
    late_over_1ms: u64,
}

/// The fake phone: one 480-sample frame of the tone every 10 ms on absolute deadlines, stamped
/// with the PC clock (offset 0), straight into `NetSide` as a phase-1 audio datagram.
fn fake_phone(mut net: NetSide, clock: PcClock, stop: &AtomicBool) -> PhoneReport {
    let mut report = PhoneReport::default();
    let mut buf = [0u8; MAX_DATAGRAM];
    let mut pcm = [0i16; FRAME_LEN];
    let start = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let n = report.frames;
        let deadline = start + Duration::from_millis(10 * n);
        if let Some(coarse) = deadline.checked_sub(SPIN)
            && let Some(wait) = coarse.checked_duration_since(Instant::now())
        {
            thread::sleep(wait);
        }
        while Instant::now() < deadline {
            thread::yield_now();
        }
        let late = Instant::now().saturating_duration_since(deadline);
        let late_us = u64::try_from(late.as_micros()).unwrap_or(u64::MAX);
        report.late_max_us = report.late_max_us.max(late_us);
        if late_us > 1_000 {
            report.late_over_1ms += 1;
        }
        let first = n * FRAME_LEN as u64;
        for (i, s) in pcm.iter_mut().enumerate() {
            *s = tone_sample(first + i as u64);
        }
        let now = clock.now_us();
        let header = AudioHeader {
            seq: n as u32,
            capture_time_us: now,
            send_time_us: now,
            sample_rate: SAMPLE_RATE,
            samples: FRAME_LEN as u16,
        };
        if let Ok(len) = encode_audio(&header, &pcm, &mut buf) {
            let _: NetEvent = net.on_datagram(&buf[..len], now);
        }
        report.frames += 1;
    }
    report
}

/// The counters a soak reports, read at the start and at the end of the scanned stretch.
#[derive(Debug, Default, Clone, Copy)]
struct Counters {
    silence_frames: u64,
    lost: u64,
    late: u64,
    frames_shed: u64,
    samples_dropped: u64,
    samples_duplicated: u64,
    resyncs: u64,
    ring_full: u64,
    health_errors: u64,
}

impl Counters {
    fn read(s: &Stats, out: &StreamHealth, input: &StreamHealth) -> Self {
        let r = |a: &AtomicU64| a.load(Ordering::Relaxed);
        Self {
            silence_frames: r(&s.silence_frames),
            lost: r(&s.lost),
            late: r(&s.late),
            frames_shed: r(&s.frames_shed),
            samples_dropped: r(&s.samples_dropped),
            samples_duplicated: r(&s.samples_duplicated),
            resyncs: r(&s.resyncs),
            ring_full: r(&s.ring_full),
            health_errors: out.errors() + input.errors(),
        }
    }

    fn since(self, start: Self) -> Self {
        Self {
            silence_frames: self.silence_frames - start.silence_frames,
            lost: self.lost - start.lost,
            late: self.late - start.late,
            frames_shed: self.frames_shed - start.frames_shed,
            samples_dropped: self.samples_dropped - start.samples_dropped,
            samples_duplicated: self.samples_duplicated - start.samples_duplicated,
            resyncs: self.resyncs - start.resyncs,
            ring_full: self.ring_full - start.ring_full,
            health_errors: self.health_errors - start.health_errors,
        }
    }
}

/// Where the scan of the recording is.
enum Scan {
    /// No tone yet.
    Waiting,
    /// Tone present: skipping the start and measuring the recorded peak.
    Settling { left: usize, peak: f32 },
    /// Counting.
    Counting(Discontinuities),
}

pub fn soak(args: &SoakArgs, dir: &DataDir, stop: &Arc<AtomicBool>) -> anyhow::Result<()> {
    // VB-CABLE on both ends at 48 kHz, by name, or a setup error (exit code 2) before anything
    // is opened. Nothing else is ever opened.
    let devs = run::check_devices()?;
    // Not alongside `run`/`pair` on the same data folder: both would play into CABLE Input.
    let _instance = InstanceLock::acquire(dir)?;
    println!(
        "soak: plays a steady tone into \"{}\". Leave any voice call that uses \"{}\" as its \
         microphone first: the others in the call would hear it.",
        devs.out_name, devs.cap_name
    );
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |t| t.as_secs());
    let stamp = report::utc_stamp(unix);
    let (net, audio, stats) = receiver(ReceiverConfig {
        frame_len: FRAME_LEN,
        target_frames: 2,
        capacity_frames: CAPACITY_FRAMES,
        correction_interval: CORRECTION_INTERVAL,
    });

    let (samples_tx, mut samples_rx) = RingBuffer::<f32>::new(RING_SAMPLES);
    let (blocks_tx, mut blocks_rx) = RingBuffer::<Block>::new(RING_BLOCKS);
    let overflow = Arc::new(AtomicU64::new(0));
    let in_health = Arc::new(StreamHealth::default());
    let in_cfg = devices::low_latency_config(&devs.cap_mix);
    let recorder = Recorder::new(
        usize::from(in_cfg.channels),
        samples_tx,
        blocks_tx,
        Arc::clone(&overflow),
    );
    let in_stream = measure::build_input(
        &devs.cap_dev,
        &in_cfg,
        devs.cap_mix.sample_format(),
        recorder,
        &in_health,
    )?;
    in_stream.play().context("cannot start recording")?;
    let output = run::open_output(
        &devs,
        audio,
        args.output_frames,
        args.render_mode,
        args.render_period_frames,
    )?;
    output.health.wait_for_callbacks(Duration::from_secs(1));
    println!(
        "soak: {} min into \"{}\", recording \"{}\"; output {:?} {:?}: {}",
        args.minutes,
        devs.out_name,
        devs.cap_name,
        args.render_mode,
        output.stream_cfg.buffer_size,
        output.health.sizes_text()
    );

    // The fake phone stamps with the PC clock itself.
    stats.offset.set(0);
    let phone_stop = Arc::new(AtomicBool::new(false));
    let phone = {
        let phone_stop = Arc::clone(&phone_stop);
        let clock = output.clock;
        thread::Builder::new()
            .name("pcphonic-soak-phone".into())
            .spawn(move || fake_phone(net, clock, &phone_stop))
            .context("cannot start the fake phone")?
    };

    let target = u64::from(args.minutes) * 60 * u64::from(SAMPLE_RATE);
    let mut scan = Scan::Waiting;
    let mut scanned: u64 = 0;
    // Every capture block (its timestamp map), and samples taken from the ring so far.
    let mut blocks: Vec<Block> = Vec::with_capacity(target as usize / 480 + 4_096);
    let mut popped: u64 = 0;
    let mut count_from: u64 = 0;
    let mut start = Counters::default();
    let mut chunk: Vec<f32> = Vec::with_capacity(RING_SAMPLES);
    let mut last_input = Instant::now();
    let mut last_progress = Instant::now();
    let result = loop {
        if stop.load(Ordering::Relaxed) || scanned >= target {
            break Ok(());
        }
        thread::sleep(POLL);
        while let Ok(b) = blocks_rx.pop() {
            blocks.push(b);
        }
        let chunk_base = popped;
        chunk.clear();
        while let Ok(s) = samples_rx.pop() {
            chunk.push(s);
        }
        popped += chunk.len() as u64;
        if chunk.is_empty() {
            if last_input.elapsed() > NO_INPUT_TIMEOUT {
                break Err(anyhow::anyhow!(
                    "no audio arrives from \"{}\"",
                    devs.cap_name
                ));
            }
            continue;
        }
        last_input = Instant::now();
        if let Some(kind) = output.health.fatal().or_else(|| in_health.fatal()) {
            break Err(anyhow::anyhow!("an audio stream stopped ({kind})"));
        }
        if overflow.load(Ordering::Relaxed) > 0 {
            break Err(anyhow::anyhow!(
                "the recording fell behind (ring overflow); results would be wrong"
            ));
        }
        let mut rest: &[f32] = &chunk;
        while !rest.is_empty() {
            match &mut scan {
                Scan::Waiting => match rest.iter().position(|x| x.abs() > ONSET_LEVEL) {
                    Some(i) => {
                        rest = &rest[i..];
                        scan = Scan::Settling {
                            left: SETTLE_SAMPLES,
                            peak: 0.0,
                        };
                    }
                    None => rest = &[],
                },
                Scan::Settling { left, peak } => {
                    let n = (*left).min(rest.len());
                    *peak = rest[..n].iter().fold(*peak, |m, x| m.max(x.abs()));
                    *left -= n;
                    rest = &rest[n..];
                    if *left == 0 {
                        let peak = *peak;
                        println!("soak: tone found (recorded peak {peak:.3}); counting");
                        count_from = chunk_base + (chunk.len() - rest.len()) as u64;
                        let _ = output.health.take_intervals();
                        start = Counters::read(&stats, &output.health, &in_health);
                        // Output latency over the counted stretch only.
                        let _ = stats.output.take();
                        scan = Scan::Counting(Discontinuities::new(peak, TONE_HZ, SAMPLE_RATE));
                    }
                }
                Scan::Counting(d) => {
                    let n = (target - scanned).min(rest.len() as u64) as usize;
                    d.push(&rest[..n]);
                    scanned += n as u64;
                    rest = &[];
                }
            }
        }
        if last_progress.elapsed() >= PROGRESS_EVERY
            && let Scan::Counting(d) = &scan
        {
            last_progress = Instant::now();
            let now = Counters::read(&stats, &output.health, &in_health).since(start);
            println!(
                "soak: {:.1} min, {} discontinuities, {} silence frames, {} stream errors",
                scanned as f64 / f64::from(SAMPLE_RATE) / 60.0,
                d.count(),
                now.silence_frames,
                now.health_errors
            );
        }
    };

    // End of the scanned stretch: read everything before the phone stops (its stop is itself a
    // dropout), then stop the recording, the phone and the output, in that order.
    let end = Counters::read(&stats, &output.health, &in_health);
    let latency = stats.output.snapshot();
    let intervals = output.health.take_intervals();
    drop(in_stream);
    while let Ok(b) = blocks_rx.pop() {
        blocks.push(b);
    }
    phone_stop.store(true, Ordering::Relaxed);
    let phone = phone.join();
    let ring_frames = output.health.ring_frames();
    let callback_frames = output.health.callback_frames();
    let buffer = format!("{:?}", output.stream_cfg.buffer_size);
    let render_stream = output.lowlat.clone();
    // Counted while our own streams still run: only other apps matter.
    let readers = listeners::snapshot(listeners::Side::Readers).ok();
    let writers = listeners::snapshot(listeners::Side::Writers).ok();
    let realtime_denied = output.health.realtime_denied();
    drop(output);
    result?;
    // A panicking phone must not read as a punctual one.
    let Ok(phone) = phone else {
        bail!("the fake phone thread failed; the run is not valid");
    };
    let Scan::Counting(mut d) = scan else {
        bail!("the tone never reached \"{}\"", devs.cap_name);
    };
    d.finish();
    let c = end.since(start);
    let seconds = scanned as f64 / f64::from(SAMPLE_RATE);
    let secs = |at: u64| (at as f64 / f64::from(SAMPLE_RATE) * 1000.0).round() / 1000.0;
    let capture = capture_timing(&blocks, count_from);
    let breaks: Vec<serde_json::Value> = d
        .breaks()
        .iter()
        .map(|b| {
            let at_us = time_at(&blocks, count_from + b.at);
            serde_json::json!({
                "offset_s": secs(b.at),
                "kind": b.kind.name(),
                "after_long_callback_ms": at_us.and_then(|t| after_long_ms(&intervals.long_at_us, t)),
            })
        })
        .collect();
    let level_shifts: Vec<f64> = d.level_shifts().iter().map(|&at| secs(at)).collect();
    let capture_jumps: Vec<f64> = capture
        .jumps_at
        .iter()
        .map(|&i| secs(i.saturating_sub(count_from)))
        .collect();

    println!(
        "soak: {:.1} min scanned | discontinuities {} | silence frames {} | stream errors {} | \
         output latency p50 {} us p99 {} us | ring {:?} frames",
        seconds / 60.0,
        d.count(),
        c.silence_frames,
        c.health_errors,
        latency.p50_us,
        latency.p99_us,
        ring_frames
    );
    println!(
        "soak: output callbacks every p50 {} us p99 {} us max {} us, {} over 1.5x their period | \
         capture timestamp jumps {} (max {} us) | level shifts {}",
        intervals.p50_us,
        intervals.p99_us,
        intervals.max_us,
        intervals.long,
        capture.jumps_at.len(),
        capture.max_deviation_us,
        level_shifts.len()
    );
    fs::create_dir_all(&args.out_dir)
        .with_context(|| format!("cannot create {}", args.out_dir.display()))?;
    let path = args.out_dir.join(format!("{stamp}-soak.json"));
    let json = serde_json::json!({
        "kind": "soak",
        "started_utc": stamp,
        "minutes_requested": args.minutes,
        "seconds_scanned": seconds,
        "stopped_early": scanned < target,
        "output_device": devs.out_name,
        "input_device": devs.cap_name,
        "output_frames": args.output_frames,
        "render_mode": args.render_mode,
        "render_period_frames": args.render_period_frames,
        "render_stream": render_stream,
        "cable_output_readers": readers,
        "cable_input_writers": writers,
        "output_buffer": buffer,
        "ring_frames": ring_frames,
        "callback_frames": callback_frames,
        "output_latency_p50_us": latency.p50_us,
        "output_latency_p99_us": latency.p99_us,
        "output_latency_max_us": latency.max_us,
        "health_errors": c.health_errors,
        "realtime_denied": realtime_denied,
        "silence_frames": c.silence_frames,
        "discontinuities": d.count(),
        "breaks": breaks,
        "level_shifts_s": level_shifts,
        "output_callbacks": {
            "count": intervals.count,
            "interval_p50_us": intervals.p50_us,
            "interval_p99_us": intervals.p99_us,
            "interval_max_us": intervals.max_us,
            "over_1_5x_period": intervals.long,
        },
        "capture_timing": {
            "jumps": capture.jumps_at.len(),
            "jumps_s": capture_jumps,
            "max_deviation_us": capture.max_deviation_us,
        },
        "playout": {
            "lost": c.lost,
            "late": c.late,
            "frames_shed": c.frames_shed,
            "samples_dropped": c.samples_dropped,
            "samples_duplicated": c.samples_duplicated,
            "resyncs": c.resyncs,
            "ring_full": c.ring_full,
        },
        "fake_phone": {
            "frames": phone.frames,
            "late_max_us": phone.late_max_us,
            "late_over_1ms": phone.late_over_1ms,
        },
        "tone": { "hz": TONE_HZ, "peak": TONE_PEAK, "step_factor": STEP_FACTOR },
    });
    fs::write(&path, serde_json::to_string_pretty(&json)?)
        .with_context(|| format!("cannot write {}", path.display()))?;
    println!("Wrote {}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const FREQ: f64 = 440.0;

    fn sine(n: usize, start: usize) -> Vec<f32> {
        (start..start + n)
            .map(|i| {
                (0.5 * (2.0 * std::f64::consts::PI * FREQ * i as f64 / f64::from(RATE)).sin())
                    as f32
            })
            .collect()
    }

    #[test]
    fn clean_sine_has_no_discontinuity() {
        assert_eq!(count_discontinuities(&sine(5 * 48_000, 0), FREQ, RATE), 0);
        // A recording at another level (VB-CABLE or Windows volume) is judged on its own peak.
        let quiet: Vec<f32> = sine(48_000, 7).iter().map(|x| x * 0.1).collect();
        assert_eq!(count_discontinuities(&quiet, FREQ, RATE), 0);
    }

    #[test]
    fn three_inserted_gaps_are_three_discontinuities() {
        // The sine keeps its phase across each gap (the playout inserts silence, then the stream
        // goes on), as an underrun sounds. One gap starts exactly on a zero crossing, where the
        // step into silence is tiny: the silent stretch itself must still count.
        let mut x = Vec::new();
        let mut pos = 0;
        for (len, gap) in [(48_000, 480), (12_345, 960), (24_000, 240), (30_000, 0)] {
            x.extend(sine(len, pos));
            pos += len;
            x.extend(std::iter::repeat_n(0.0, gap));
        }
        assert_eq!(count_discontinuities(&x, FREQ, RATE), 3);
    }

    #[test]
    fn a_skipped_stretch_counts_once() {
        // Samples missing without silence (a jump in phase) is a discontinuity too.
        let mut x = sine(24_000, 0);
        x.extend(sine(24_000, 24_000 + 30));
        assert_eq!(count_discontinuities(&x, FREQ, RATE), 1);
    }

    fn kinds(d: &Discontinuities) -> Vec<(u64, BreakKind)> {
        d.breaks().iter().map(|b| (b.at, b.kind)).collect()
    }

    #[test]
    fn breaks_are_placed_and_classified() {
        // A gap at 10 000, a phase skip at 30 480 and a sudden halving at a peak of the tone.
        let mut x = sine(10_000, 0);
        x.extend(std::iter::repeat_n(0.0, 480));
        x.extend(sine(20_000, 10_000));
        x.extend(sine(20_000, 30_000 + 30));
        let mut tail = sine(20_000, 50_030);
        let peak_at = (0..200)
            .max_by(|&a, &b| tail[a].total_cmp(&tail[b]))
            .unwrap();
        for s in &mut tail[peak_at..] {
            *s *= 0.5;
        }
        x.extend(tail);
        let mut d = Discontinuities::new(0.5, FREQ, RATE);
        d.push(&x);
        let start_of_tail = 10_000 + 480 + 20_000 + 20_000;
        assert_eq!(
            kinds(&d),
            vec![
                (10_000, BreakKind::Gap),
                (30_480, BreakKind::Step),
                ((start_of_tail + peak_at) as u64, BreakKind::LevelJump),
            ]
        );
        assert_eq!(d.count(), 3);
    }

    #[test]
    fn slow_level_change_is_reported_but_not_a_break() {
        // Windows ducking or a volume change: the tone fades to 60 % over 20 ms, no step.
        let mut x = sine(48_000, 0);
        let fade: Vec<f32> = sine(48_000, 48_000)
            .iter()
            .enumerate()
            .map(|(i, s)| s * (1.0 - 0.4 * (i as f32 / 960.0).min(1.0)))
            .collect();
        x.extend(fade);
        let mut d = Discontinuities::new(0.5, FREQ, RATE);
        d.push(&x);
        assert_eq!(d.count(), 0);
        assert_eq!(d.level_shifts().len(), 1, "{:?}", d.level_shifts());
        let at = d.level_shifts()[0];
        assert!((48_000..48_000 + 2_000).contains(&at), "{at}");
    }

    #[test]
    fn streaming_in_chunks_counts_the_same() {
        let mut x = sine(20_000, 0);
        x.extend(std::iter::repeat_n(0.0, 700));
        x.extend(sine(20_000, 20_000));
        let mut d = Discontinuities::new(0.5, FREQ, RATE);
        for c in x.chunks(97) {
            d.push(c);
        }
        assert_eq!(d.count(), count_discontinuities(&x, FREQ, RATE));
        assert_eq!(d.count(), 1);
    }

    #[test]
    fn a_break_still_being_classified_is_kept_by_finish() {
        let mut x = sine(10_000, 0);
        x.extend(sine(100, 10_000 + 30));
        let mut d = Discontinuities::new(0.5, FREQ, RATE);
        d.push(&x);
        assert_eq!((d.count(), d.breaks().len()), (1, 0));
        d.finish();
        assert_eq!(kinds(&d), vec![(10_000, BreakKind::Step)]);
    }

    fn blocks(spec: &[(u64, u64)]) -> Vec<Block> {
        spec.iter()
            .map(|&(index, capture_us)| Block {
                index,
                capture_us,
                callback_us: 0,
            })
            .collect()
    }

    #[test]
    fn capture_jumps_are_found_from_the_given_index() {
        // 480-sample blocks every 10 ms; the block at 1 920 is stamped 20 ms late, and so is
        // everything after it (a hole in the capture stream). Another jump before `from` is ignored.
        let b = blocks(&[
            (0, 0),
            (480, 30_000),
            (960, 40_000),
            (1_440, 50_000),
            (1_920, 80_000),
            (2_400, 90_000),
        ]);
        let t = capture_timing(&b, 960);
        assert_eq!(t.jumps_at, vec![1_920]);
        assert_eq!(t.max_deviation_us, 20_000);
        assert_eq!(time_at(&b, 2_000), Some(80_000 + 1_666));
        assert_eq!(time_at(&b, 0), Some(0));
    }

    #[test]
    fn a_break_is_tied_to_the_latest_long_callback_before_it() {
        let long = [1_000_000, 2_000_000, 2_400_000];
        assert_eq!(after_long_ms(&long, 2_500_000), Some(100.0));
        assert_eq!(after_long_ms(&long, 1_400_000), Some(400.0));
        assert_eq!(after_long_ms(&long, 1_600_000), None, "over 500 ms after");
        assert_eq!(after_long_ms(&long, 900_000), None, "before any");
    }

    #[test]
    fn fake_phone_tone_is_continuous_across_frames_and_periods() {
        let x: Vec<f32> = (0..10 * TONE_PERIOD_SAMPLES + 7)
            .map(|k| f32::from(tone_sample(k)) / 32_768.0)
            .collect();
        assert_eq!(count_discontinuities(&x, TONE_HZ, SAMPLE_RATE), 0);
        assert_eq!(tone_sample(0), 0);
        assert_eq!(tone_sample(TONE_PERIOD_SAMPLES), 0);
    }
}
