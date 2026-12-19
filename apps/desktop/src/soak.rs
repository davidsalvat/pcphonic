//! Hidden `pcphonic-desktop soak`: experiment E1 (spec phase 3 §6).
//!
//! The real [`Renderer`](crate::run::Renderer) plays into "CABLE Input" exactly as `run` does
//! (same jitter buffer, playout and output stream), fed in-process by a fake phone: a thread
//! that pushes a 440 Hz sine through `NetSide` every 10 ms on the PC clock, with the clock offset
//! set to 0. "CABLE Output" is recorded at the same time and scanned for discontinuities; each
//! one is a dropout somewhere between the playout and VB-CABLE. Only the two VB-CABLE endpoints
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
use crate::clock::PcClock;
use crate::devices;
use crate::health::StreamHealth;
use crate::measure::{self, Block, Recorder};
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
#[derive(Debug, Clone)]
pub struct Discontinuities {
    threshold: f32,
    flat_level: f32,
    last: Option<f32>,
    flat: usize,
    hold: usize,
    count: u64,
}

impl Discontinuities {
    /// For a sine of `freq_hz` at `rate` Hz whose recorded peak is `peak`.
    pub fn new(peak: f32, freq_hz: f64, rate: u32) -> Self {
        let max_step =
            2.0 * f64::from(peak) * (std::f64::consts::PI * freq_hz / f64::from(rate.max(1))).sin();
        Self {
            threshold: STEP_FACTOR * max_step as f32,
            flat_level: FLAT_LEVEL * peak,
            last: None,
            flat: 0,
            hold: 0,
            count: 0,
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        for &x in samples {
            let mut event = self
                .last
                .is_some_and(|prev| (x - prev).abs() > self.threshold);
            if x.abs() <= self.flat_level {
                self.flat += 1;
                // The whole silent stretch keeps the event open, however long it is.
                event |= self.flat >= FLAT_RUN;
            } else {
                self.flat = 0;
            }
            self.hold = self.hold.saturating_sub(1);
            if event {
                if self.hold == 0 {
                    self.count += 1;
                }
                self.hold = MERGE_SAMPLES;
            }
            self.last = Some(x);
        }
    }

    pub fn count(&self) -> u64 {
        self.count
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

pub fn soak(args: &SoakArgs, stop: &Arc<AtomicBool>) -> anyhow::Result<()> {
    // VB-CABLE on both ends at 48 kHz, by name, or a setup error (exit code 2) before anything
    // is opened. Nothing else is ever opened.
    let devs = run::check_devices()?;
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
    let output = run::open_output(&devs, audio, args.output_frames)?;
    output.health.wait_for_callbacks(Duration::from_secs(1));
    println!(
        "soak: {} min into \"{}\", recording \"{}\"; output {:?}: {}",
        args.minutes,
        devs.out_name,
        devs.cap_name,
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
    let mut start = Counters::default();
    let mut chunk: Vec<f32> = Vec::with_capacity(RING_SAMPLES);
    let mut last_input = Instant::now();
    let mut last_progress = Instant::now();
    let result = loop {
        if stop.load(Ordering::Relaxed) || scanned >= target {
            break Ok(());
        }
        thread::sleep(POLL);
        while blocks_rx.pop().is_ok() {}
        chunk.clear();
        while let Ok(s) = samples_rx.pop() {
            chunk.push(s);
        }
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
    drop(in_stream);
    phone_stop.store(true, Ordering::Relaxed);
    let phone = phone.join().unwrap_or_default();
    let ring_frames = output.health.ring_frames();
    let callback_frames = output.health.callback_frames();
    let buffer = format!("{:?}", output.stream_cfg.buffer_size);
    let realtime_denied = output.health.realtime_denied();
    drop(output);
    result?;
    let Scan::Counting(d) = scan else {
        bail!("the tone never reached \"{}\"", devs.cap_name);
    };
    let c = end.since(start);
    let seconds = scanned as f64 / f64::from(SAMPLE_RATE);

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
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |t| t.as_secs());
    let stamp = report::utc_stamp(unix);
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
    fn fake_phone_tone_is_continuous_across_frames_and_periods() {
        let x: Vec<f32> = (0..10 * TONE_PERIOD_SAMPLES + 7)
            .map(|k| f32::from(tone_sample(k)) / 32_768.0)
            .collect();
        assert_eq!(count_discontinuities(&x, TONE_HZ, SAMPLE_RATE), 0);
        assert_eq!(tone_sample(0), 0);
        assert_eq!(tone_sample(TONE_PERIOD_SAMPLES), 0);
    }
}
