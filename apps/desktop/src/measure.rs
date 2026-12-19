//! `pcphonic-desktop measure acoustic|cable`: chirp out, chirp back in, delay from the WASAPI
//! timestamps.
//!
//! - acoustic (method B): default speakers → air → phone (running) → PC `run` → VB-CABLE →
//!   recorded on "CABLE Output". Needs `run` active in another terminal and the phone next to
//!   the speaker.
//! - cable: "CABLE Input" → "CABLE Output" directly: VB-CABLE's own delay. Each chirp's delay is
//!   split into our render stream, VB-CABLE and the reading stream's own buffer
//!   (`pcphonic_engine::cable_split`, own-driver plan stage 1, Task 1.1). The hidden
//!   `--render-mode` writes through `crate::wasapi_lowlat` instead of cpal (Task 1.2).
//! - cable-info (hidden): VB-CABLE's periods and formats, and how many apps use each end.
//!
//! Both callbacks only copy samples and timestamps into preallocated `rtrb` rings; detection
//! (`pcphonic_engine::chirp::detect`) runs on the main thread.

use std::collections::VecDeque;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, InputCallbackInfo, OutputCallbackInfo, SampleFormat, SizedSample};
use pcphonic_engine::cable_split::{CableSplit, split};
use pcphonic_engine::chirp::{chirp, detect};
use pcphonic_proto::wire::SAMPLE_RATE;
use rtrb::{Producer, RingBuffer};
use tracing::{info, warn};

use crate::cli::{MeasureArgs, MeasureKind};
use crate::clock;
use crate::devices::{self, Direction, SetupError};
use crate::health::StreamHealth;
use crate::listeners::{self, Side};
use crate::report;
use crate::wasapi_lowlat::{self, LowLatStream, RenderMode};

/// One chirp every 1.5 s.
const PERIOD_FRAMES: u64 = SAMPLE_RATE as u64 * 3 / 2;
/// First chirp 0.5 s after start, once both streams run.
const FIRST_FRAME: u64 = SAMPLE_RATE as u64 / 2;
const CHIRP_F0: f32 = 1_000.0;
const CHIRP_F1: f32 = 8_000.0;
const CHIRP_MS: u32 = 50;
const GAIN: f32 = 0.5;
const THRESHOLD: f32 = 0.3;
/// Search window: from 50 ms before the chirp was written to 1 s after.
const PRE_US: u64 = 50_000;
const WINDOW_US: u64 = 1_000_000;
const WINDOW_SAMPLES: usize = ((PRE_US + WINDOW_US) * SAMPLE_RATE as u64 / 1_000_000) as usize;
/// Ring capacity: 10 s of samples.
const RING_SAMPLES: usize = SAMPLE_RATE as usize * 10;
const RING_EVENTS: usize = 4_096;
const NO_INPUT_TIMEOUT: Duration = Duration::from_secs(3);
/// Chirps are played every 1.5 s; none for this long means the output stream died.
const NO_PLAY_TIMEOUT: Duration = Duration::from_secs(5);

/// A chirp handed to the output device.
#[derive(Debug, Clone, Copy, Default)]
struct PlayEvent {
    /// When its first sample was handed to the device (callback instant + offset in the buffer).
    written_us: u64,
    /// What the output stream reported it adds after that (`playback − callback`).
    output_latency_us: u64,
}

/// Start of an input block: sample index in the recording, its capture instant and when the
/// callback that carried it ran.
#[derive(Debug, Clone, Copy, Default)]
pub struct Block {
    pub index: u64,
    pub capture_us: u64,
    pub callback_us: u64,
}

/// Output callback state.
struct ChirpPlayer {
    chirp: Box<[f32]>,
    channels: usize,
    frame: u64,
    pos: Option<usize>,
    plays: Producer<PlayEvent>,
    health: Arc<StreamHealth>,
}

impl ChirpPlayer {
    /// cpal entry point. Real-time safe: no allocation, lock, log or I/O.
    fn on_callback<T>(&mut self, out: &mut [T], info: &OutputCallbackInfo)
    where
        T: SizedSample + FromSample<f32>,
    {
        self.health.on_callback(out.len() / self.channels);
        let ts = info.timestamp();
        let callback_us = clock::instant_us(ts.callback);
        let latency_us = clock::instant_us(ts.playback).saturating_sub(callback_us);
        self.fill(out, callback_us, latency_us);
    }

    /// Fills an interleaved buffer whose first frame is handed over at `callback_us` and played
    /// `latency_us` later (both paths: cpal and `wasapi_lowlat`). Real-time safe.
    fn fill<T>(&mut self, out: &mut [T], callback_us: u64, latency_us: u64)
    where
        T: SizedSample + FromSample<f32>,
    {
        for (i, frame) in out.chunks_exact_mut(self.channels).enumerate() {
            if self.frame >= FIRST_FRAME && (self.frame - FIRST_FRAME).is_multiple_of(PERIOD_FRAMES)
            {
                self.pos = Some(0);
                let _ = self.plays.push(PlayEvent {
                    written_us: callback_us + clock::frames_us(i as u64, SAMPLE_RATE),
                    output_latency_us: latency_us,
                });
            }
            let v = match self.pos {
                Some(p) if p < self.chirp.len() => {
                    self.pos = Some(p + 1);
                    self.chirp[p] * GAIN
                }
                _ => {
                    self.pos = None;
                    0.0
                }
            };
            let s = T::from_sample(v);
            for x in frame {
                *x = s;
            }
            self.frame += 1;
        }
    }
}

/// Input callback state: first channel only.
pub struct Recorder {
    channels: usize,
    index: u64,
    samples: Producer<f32>,
    blocks: Producer<Block>,
    overflow: Arc<AtomicU64>,
}

impl Recorder {
    /// Records the first of `channels` into `samples` and each callback's start into `blocks`;
    /// a full ring counts in `overflow`.
    pub fn new(
        channels: usize,
        samples: Producer<f32>,
        blocks: Producer<Block>,
        overflow: Arc<AtomicU64>,
    ) -> Self {
        Self {
            channels: channels.max(1),
            index: 0,
            samples,
            blocks,
            overflow,
        }
    }

    /// Real-time safe: no allocation, lock, log or I/O.
    fn on_callback<T>(&mut self, data: &[T], info: &InputCallbackInfo)
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let ts = info.timestamp();
        if self
            .blocks
            .push(Block {
                index: self.index,
                capture_us: clock::instant_us(ts.capture),
                callback_us: clock::instant_us(ts.callback),
            })
            .is_err()
        {
            self.overflow.fetch_add(1, Ordering::Relaxed);
        }
        for frame in data.chunks_exact(self.channels) {
            if self.samples.push(frame[0].to_sample::<f32>()).is_err() {
                self.overflow.fetch_add(1, Ordering::Relaxed);
            }
            self.index += 1;
        }
    }
}

/// The recording with its timestamp map, on the main thread.
#[derive(Debug, Default)]
struct Recording {
    samples: Vec<f32>,
    blocks: Vec<Block>,
}

impl Recording {
    /// Sample index at PC time `t_us` (from the block that starts at or before it).
    fn index_at(&self, t_us: u64) -> Option<usize> {
        let k = self.blocks.partition_point(|b| b.capture_us <= t_us);
        let b = self.blocks.get(k.checked_sub(1)?)?;
        let off = (t_us - b.capture_us) * u64::from(SAMPLE_RATE) / 1_000_000;
        usize::try_from(b.index + off).ok()
    }

    /// PC time of sample `index`.
    fn time_at(&self, index: usize) -> Option<u64> {
        let index = index as u64;
        let k = self.blocks.partition_point(|b| b.index <= index);
        let b = self.blocks.get(k.checked_sub(1)?)?;
        Some(b.capture_us + clock::frames_us(index - b.index, SAMPLE_RATE))
    }

    /// PC time just after the last recorded sample.
    fn end_us(&self) -> Option<u64> {
        self.time_at(self.samples.len().checked_sub(1)?)
    }

    /// When the capture callback that carried sample `index` ran.
    fn delivered_at(&self, index: usize) -> Option<u64> {
        let k = self.blocks.partition_point(|b| b.index <= index as u64);
        Some(self.blocks.get(k.checked_sub(1)?)?.callback_us)
    }
}

/// One chirp's result, in microseconds (negative only if the timestamps disagree).
#[derive(Debug, Clone, Copy)]
struct RunResult {
    raw_us: i64,
    adjusted_us: i64,
    split: CableSplit,
}

/// Nearest-rank percentile of sorted values.
fn percentile(sorted: &[f64], q: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((q * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    Some(sorted[rank - 1])
}

fn sorted_ms(values: impl Iterator<Item = i64>) -> Vec<f64> {
    let mut v: Vec<f64> = values.map(|us| us as f64 / 1000.0).collect();
    v.sort_by(f64::total_cmp);
    v
}
/// The hidden `--output-frames` (experiment E1) and `--render-mode` apply to `cable` only: the
/// speakers' stream is never resized or reopened, so `acoustic` refuses them before any device is
/// opened. `--output-frames` sizes the cpal stream only.
fn output_frames(kind: &MeasureKind) -> anyhow::Result<Option<u32>> {
    match kind {
        MeasureKind::Acoustic(a) if a.output_frames.is_some() => {
            anyhow::bail!("--output-frames is for `measure cable` only")
        }
        MeasureKind::Acoustic(a)
            if a.render_mode != RenderMode::Cpal || a.render_period_frames.is_some() =>
        {
            anyhow::bail!("--render-mode is for `measure cable` only")
        }
        MeasureKind::Cable(a)
            if a.render_mode == RenderMode::Cpal && a.render_period_frames.is_some() =>
        {
            anyhow::bail!(
                "--render-period-frames applies to the iac3 and exclusive render modes only"
            )
        }
        MeasureKind::Cable(a) if a.output_frames.is_some() && a.render_mode != RenderMode::Cpal => {
            anyhow::bail!("--output-frames applies to the cpal render mode only")
        }
        MeasureKind::Acoustic(_) | MeasureKind::CableInfo => Ok(None),
        MeasureKind::Cable(a) => Ok(a.output_frames),
    }
}

/// `measure cable-info`: prints VB-CABLE's periods and formats and the session counts as JSON.
fn cable_info() -> anyhow::Result<()> {
    let probe = wasapi_lowlat::probe()?;
    let readers = listeners::snapshot(Side::Readers)?;
    let writers = listeners::snapshot(Side::Writers)?;
    let json = serde_json::json!({
        "probe": probe,
        "cable_output_readers": readers,
        "cable_input_writers": writers,
    });
    println!("{}", serde_json::to_string_pretty(&json)?);
    Ok(())
}

/// The chirp stream on the output device: cpal, or the low-latency path into "CABLE Input".
#[allow(
    dead_code,
    reason = "the variants only keep their stream running until dropped"
)]
enum OutStream {
    Cpal(cpal::Stream),
    LowLat(LowLatStream),
}

pub fn measure(kind: &MeasureKind, stop: &Arc<AtomicBool>) -> anyhow::Result<()> {
    let (args, label) = match kind {
        MeasureKind::Acoustic(a) => (a, "acoustic"),
        MeasureKind::Cable(a) => (a, "cable"),
        MeasureKind::CableInfo => return cable_info(),
    };
    let frames = output_frames(kind)?;
    let mode = args.render_mode;
    let host = cpal::default_host();

    // Devices and the 48 kHz check first (exit code 2 on a setup problem).
    let (out_name, out_dev) = match kind {
        MeasureKind::Acoustic(_) => {
            let dev = host
                .default_output_device()
                .ok_or(SetupError::NoDefaultOutput)?;
            let name = dev
                .description()
                .map_or_else(|_| "default output".to_owned(), |d| d.name().to_owned());
            devices::check_default_output_not_cable(&name)?;
            (name, dev)
        }
        MeasureKind::Cable(_) | MeasureKind::CableInfo => {
            let outputs = devices::list(&host, Direction::Output)?;
            let name = devices::cable_playback(&devices::names(&outputs))?.to_owned();
            let dev = devices::take(outputs, &name)
                .context("the VB-CABLE playback device disappeared")?;
            (name, dev)
        }
    };
    let inputs = devices::list(&host, Direction::Input)?;
    let in_name = devices::cable_capture(&devices::names(&inputs))?.to_owned();
    let in_dev =
        devices::take(inputs, &in_name).context("the VB-CABLE recording device disappeared")?;
    let out_mix = devices::mix_config(&out_dev, Direction::Output)?;
    devices::check_rate(&out_name, out_mix.sample_rate())?;
    let in_mix = devices::mix_config(&in_dev, Direction::Input)?;
    devices::check_rate(&in_name, in_mix.sample_rate())?;
    // Who else uses the cable (counts only): another writer mixes into the chirps, another
    // reader hears them.
    let readers = listeners::snapshot(Side::Readers).ok();
    let writers = listeners::snapshot(Side::Writers).ok();
    if writers.is_some_and(|w| w.others_active > 0) {
        warn!("another app is writing into \"CABLE Input\": its audio mixes with the chirps");
    }
    if readers.is_some_and(|r| r.others_active > 0) {
        warn!("another app is reading \"CABLE Output\": it hears the chirps");
    }

    let reference = chirp(SAMPLE_RATE, CHIRP_F0, CHIRP_F1, CHIRP_MS);
    let (plays_tx, mut plays_rx) = RingBuffer::<PlayEvent>::new(RING_EVENTS);
    let (samples_tx, mut samples_rx) = RingBuffer::<f32>::new(RING_SAMPLES);
    let (blocks_tx, mut blocks_rx) = RingBuffer::<Block>::new(RING_EVENTS);
    let overflow = Arc::new(AtomicU64::new(0));
    let out_health = Arc::new(StreamHealth::default());
    let in_health = Arc::new(StreamHealth::default());

    let in_cfg = devices::low_latency_config(&in_mix);
    let recorder = Recorder {
        channels: usize::from(in_cfg.channels.max(1)),
        index: 0,
        samples: samples_tx,
        blocks: blocks_tx,
        overflow: Arc::clone(&overflow),
    };
    let in_stream = build_input(
        &in_dev,
        &in_cfg,
        in_mix.sample_format(),
        recorder,
        &in_health,
    )?;
    let out_cfg = devices::config_with_frames(&out_mix, frames);
    in_stream.play().context("cannot start recording")?;
    let out_stream = if mode == RenderMode::Cpal {
        let player = ChirpPlayer {
            chirp: reference.clone().into_boxed_slice(),
            channels: usize::from(out_cfg.channels.max(1)),
            frame: 0,
            pos: None,
            plays: plays_tx,
            health: Arc::clone(&out_health),
        };
        let s = build_output(
            &out_dev,
            &out_cfg,
            out_mix.sample_format(),
            player,
            &out_health,
        )?;
        s.play().context("cannot start playback")?;
        OutStream::Cpal(s)
    } else {
        // Only "CABLE Input" (`cable` refuses the mode for `acoustic` above): the low-latency
        // path never opens another device.
        drop(out_dev);
        let mut player = ChirpPlayer {
            chirp: reference.clone().into_boxed_slice(),
            channels: 1,
            frame: 0,
            pos: None,
            plays: plays_tx,
            health: Arc::clone(&out_health),
        };
        // The stream's channel count is known once it is open: it comes with every buffer.
        let s = LowLatStream::start(
            mode,
            args.render_period_frames,
            Arc::clone(&out_health),
            move |buf, ch, cb, lat| {
                player.channels = ch.max(1);
                player.fill(buf, cb, lat);
            },
        )?;
        OutStream::LowLat(s)
    };
    // The default speaker's name can be personal (Bluetooth): never logged or saved.
    let out_label = match kind {
        MeasureKind::Acoustic(_) => "default output".to_owned(),
        _ => out_name.clone(),
    };
    info!(output = %out_label, input = %in_name, runs = args.runs, ?mode, "measuring ({label})");
    out_health.wait_for_callbacks(Duration::from_secs(1));
    let stream_info = match &out_stream {
        OutStream::LowLat(s) => Some(s.info.clone()),
        OutStream::Cpal(_) => None,
    };
    match &stream_info {
        Some(i) => println!(
            "output stream: {:?}, {} ch {:?}, period {} frames, buffer {} frames, stream latency \
             {:.1} ms",
            i.mode,
            i.channels,
            i.kind,
            i.period_frames,
            i.buffer_frames,
            i.stream_latency_us as f64 / 1000.0
        ),
        None => println!("output stream: {}", out_health.sizes_text()),
    }

    let mut rec = Recording::default();
    let mut pending: VecDeque<PlayEvent> = VecDeque::new();
    let mut results: Vec<RunResult> = Vec::new();
    let mut attempts: u32 = 0;
    let mut last_input = Instant::now();
    let mut last_play = Instant::now();
    while attempts < args.runs && !stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(20));
        while let Ok(b) = blocks_rx.pop() {
            rec.blocks.push(b);
        }
        let before = rec.samples.len();
        while let Ok(s) = samples_rx.pop() {
            rec.samples.push(s);
        }
        if rec.samples.len() > before {
            last_input = Instant::now();
        } else if last_input.elapsed() > NO_INPUT_TIMEOUT {
            bail!("no audio arrives from \"{in_name}\"");
        }
        while let Ok(p) = plays_rx.pop() {
            pending.push_back(p);
            last_play = Instant::now();
        }
        if last_play.elapsed() > NO_PLAY_TIMEOUT {
            bail!(
                "no chirp was played for {} s: the output stream stopped",
                NO_PLAY_TIMEOUT.as_secs()
            );
        }
        for (side, h) in [("output", &out_health), ("recording", &in_health)] {
            if let Some(k) = h.fatal() {
                bail!("the {side} stream stopped ({k})");
            }
        }
        if overflow.load(Ordering::Relaxed) > 0 {
            bail!("the recording fell behind (ring overflow); results would be wrong");
        }

        let Some(end) = rec.end_us() else { continue };
        while let Some(&play) = pending.front() {
            if end < play.written_us + WINDOW_US {
                break;
            }
            pending.pop_front();
            attempts += 1;
            let found = rec
                .index_at(play.written_us.saturating_sub(PRE_US))
                .and_then(|start| {
                    let stop_at = (start + WINDOW_SAMPLES).min(rec.samples.len());
                    let window = rec.samples.get(start..stop_at)?;
                    let at = start + detect(&reference, window, THRESHOLD)?;
                    Some((rec.time_at(at)?, rec.delivered_at(at)?))
                });
            match found {
                Some((arrive_us, delivered_us)) => {
                    let raw_us = arrive_us as i64 - play.written_us as i64;
                    let r = RunResult {
                        raw_us,
                        adjusted_us: raw_us - play.output_latency_us as i64,
                        split: split(
                            play.written_us,
                            play.output_latency_us,
                            arrive_us,
                            delivered_us,
                        ),
                    };
                    println!(
                        "run {attempts}/{}: {:.1} ms raw, {:.1} ms minus reported output latency \
                         ({:.1} ms); the reading stream got it {:.1} ms after its timestamp",
                        args.runs,
                        r.raw_us as f64 / 1000.0,
                        r.adjusted_us as f64 / 1000.0,
                        play.output_latency_us as f64 / 1000.0,
                        r.split.reader_us as f64 / 1000.0,
                    );
                    results.push(r);
                }
                None => println!("run {attempts}/{}: chirp not detected", args.runs),
            }
            if attempts >= args.runs {
                break;
            }
        }
    }
    drop(out_stream);
    drop(in_stream);

    let raw = sorted_ms(results.iter().map(|r| r.raw_us));
    let adjusted = sorted_ms(results.iter().map(|r| r.adjusted_us));
    let fmt = |v: Option<f64>| v.map_or_else(|| "--".to_owned(), |v| format!("{v:.1} ms"));
    println!(
        "{label}: {} of {attempts} chirps detected | raw median {} p95 {} | minus reported output \
         latency (estimate) median {} p95 {}",
        results.len(),
        fmt(percentile(&raw, 0.5)),
        fmt(percentile(&raw, 0.95)),
        fmt(percentile(&adjusted, 0.5)),
        fmt(percentile(&adjusted, 0.95)),
    );
    let parts = split_summary(&results);
    println!(
        "split (median): render stream {} + VB-CABLE {} = {} to the capture timestamp; + reading \
         stream {} = {} until a reader has it",
        fmt(parts.render.0),
        fmt(parts.cable.0),
        fmt(parts.to_capture.0),
        fmt(parts.reader.0),
        fmt(parts.to_reader.0),
    );
    let stream_errors = out_health.errors() + in_health.errors();
    if stream_errors > 0 {
        println!("note: the audio streams reported {stream_errors} error(s)");
    }

    write_result(
        args,
        label,
        &serde_json::json!({
            "output_device": out_label,
            "input_device": in_name,
            "render_mode": mode,
            "render_period_frames": args.render_period_frames,
            "render_stream": stream_info,
            "output_ring_frames": out_health.ring_frames(),
            "output_callback_frames": out_health.callback_frames(),
            "output_buffer": format!("{:?}", out_cfg.buffer_size),
            "output_frames_requested": frames,
            "output_stream_errors": out_health.errors(),
            "recording_stream_errors": in_health.errors(),
            "cable_output_readers": readers,
            "cable_input_writers": writers,
        }),
        attempts,
        &raw,
        &adjusted,
        &parts.json(),
    )?;
    if results.is_empty() {
        bail!("no chirp was detected");
    }
    Ok(())
}

/// Median and p95 (ms) of each part of the split over the detected chirps.
#[derive(Debug, Default)]
struct SplitSummary {
    render: (Option<f64>, Option<f64>),
    cable: (Option<f64>, Option<f64>),
    reader: (Option<f64>, Option<f64>),
    to_capture: (Option<f64>, Option<f64>),
    to_reader: (Option<f64>, Option<f64>),
}

impl SplitSummary {
    fn json(&self) -> serde_json::Value {
        let pair = |p: (Option<f64>, Option<f64>)| serde_json::json!({ "median": p.0, "p95": p.1 });
        serde_json::json!({
            "render_ms": pair(self.render),
            "vbcable_ms": pair(self.cable),
            "reader_ms": pair(self.reader),
            "to_capture_ms": pair(self.to_capture),
            "to_reader_ms": pair(self.to_reader),
        })
    }
}

fn split_summary(results: &[RunResult]) -> SplitSummary {
    let stat = |f: fn(&CableSplit) -> i64| {
        let v = sorted_ms(results.iter().map(|r| f(&r.split)));
        (percentile(&v, 0.5), percentile(&v, 0.95))
    };
    SplitSummary {
        render: stat(|s| s.render_us),
        cable: stat(|s| s.cable_us),
        reader: stat(|s| s.reader_us),
        to_capture: stat(|s| s.to_capture_us),
        to_reader: stat(|s| s.to_reader_us),
    }
}

fn write_result(
    args: &MeasureArgs,
    label: &str,
    streams: &serde_json::Value,
    attempts: u32,
    raw: &[f64],
    adjusted: &[f64],
    split: &serde_json::Value,
) -> anyhow::Result<()> {
    fs::create_dir_all(&args.out_dir)
        .with_context(|| format!("cannot create {}", args.out_dir.display()))?;
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let stamp = report::utc_stamp(unix);
    let path = args.out_dir.join(format!("{stamp}-measure-{label}.json"));
    let json = serde_json::json!({
        "kind": format!("measure-{label}"),
        "started_utc": stamp,
        "streams": streams,
        "chirp": { "f0_hz": CHIRP_F0, "f1_hz": CHIRP_F1, "ms": CHIRP_MS, "threshold": THRESHOLD },
        "runs_requested": args.runs,
        "attempts": attempts,
        "detected": raw.len(),
        "raw_ms": { "median": percentile(raw, 0.5), "p95": percentile(raw, 0.95),
                    "min": raw.first(), "max": raw.last(), "sorted": raw },
        "split": split,
        "minus_output_latency_ms": { "median": percentile(adjusted, 0.5),
                                     "p95": percentile(adjusted, 0.95), "sorted": adjusted },
    });
    fs::write(&path, serde_json::to_string_pretty(&json)?)
        .with_context(|| format!("cannot write {}", path.display()))?;
    println!("Wrote {}", path.display());
    Ok(())
}

fn build_output(
    device: &cpal::Device,
    cfg: &cpal::StreamConfig,
    format: SampleFormat,
    player: ChirpPlayer,
    health: &Arc<StreamHealth>,
) -> anyhow::Result<cpal::Stream> {
    fn build<T: SizedSample + FromSample<f32>>(
        device: &cpal::Device,
        cfg: &cpal::StreamConfig,
        mut player: ChirpPlayer,
        health: Arc<StreamHealth>,
    ) -> Result<cpal::Stream, cpal::Error> {
        device.build_output_stream::<T, _, _>(
            *cfg,
            move |out, info| player.on_callback(out, info),
            // Audio thread: atomics only.
            move |err| health.on_error(err.kind()),
            None,
        )
    }
    let health = Arc::clone(health);
    let stream = match format {
        SampleFormat::F32 => build::<f32>(device, cfg, player, health),
        SampleFormat::F64 => build::<f64>(device, cfg, player, health),
        SampleFormat::I16 => build::<i16>(device, cfg, player, health),
        SampleFormat::I32 => build::<i32>(device, cfg, player, health),
        SampleFormat::I24 => build::<cpal::I24>(device, cfg, player, health),
        other => bail!("the output device uses an unsupported sample format ({other})"),
    };
    stream.context("cannot open the output stream")
}

pub fn build_input(
    device: &cpal::Device,
    cfg: &cpal::StreamConfig,
    format: SampleFormat,
    recorder: Recorder,
    health: &Arc<StreamHealth>,
) -> anyhow::Result<cpal::Stream> {
    fn build<T>(
        device: &cpal::Device,
        cfg: &cpal::StreamConfig,
        mut recorder: Recorder,
        health: Arc<StreamHealth>,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        device.build_input_stream::<T, _, _>(
            *cfg,
            move |data, info| recorder.on_callback(data, info),
            // Audio thread: atomics only.
            move |err| health.on_error(err.kind()),
            None,
        )
    }
    let health = Arc::clone(health);
    let stream = match format {
        SampleFormat::F32 => build::<f32>(device, cfg, recorder, health),
        SampleFormat::F64 => build::<f64>(device, cfg, recorder, health),
        SampleFormat::I16 => build::<i16>(device, cfg, recorder, health),
        SampleFormat::I32 => build::<i32>(device, cfg, recorder, health),
        SampleFormat::I24 => build::<cpal::I24>(device, cfg, recorder, health),
        other => bail!("\"CABLE Output\" uses an unsupported sample format ({other})"),
    };
    stream.context("cannot open the recording stream")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec_with_blocks() -> Recording {
        Recording {
            samples: vec![0.0; 960],
            blocks: vec![
                Block {
                    index: 0,
                    capture_us: 1_000_000,
                    callback_us: 1_004_000,
                },
                Block {
                    index: 480,
                    capture_us: 1_010_000,
                    callback_us: 1_014_500,
                },
            ],
        }
    }

    #[test]
    fn recording_maps_time_and_index_both_ways() {
        let r = rec_with_blocks();
        assert_eq!(r.index_at(1_000_000), Some(0));
        assert_eq!(r.index_at(1_005_000), Some(240));
        assert_eq!(r.index_at(1_012_000), Some(480 + 96));
        assert_eq!(r.index_at(999_999), None);
        assert_eq!(r.time_at(240), Some(1_005_000));
        assert_eq!(r.time_at(480 + 96), Some(1_012_000));
        assert_eq!(
            r.end_us(),
            Some(1_010_000 + clock::frames_us(479, SAMPLE_RATE))
        );
    }

    #[test]
    fn delivered_at_is_the_callback_of_the_block_carrying_the_sample() {
        let r = rec_with_blocks();
        assert_eq!(r.delivered_at(0), Some(1_004_000));
        assert_eq!(r.delivered_at(479), Some(1_004_000));
        assert_eq!(r.delivered_at(480 + 96), Some(1_014_500));
        assert_eq!(Recording::default().delivered_at(0), None);
    }

    fn args(output_frames: Option<u32>, render_mode: RenderMode) -> MeasureArgs {
        MeasureArgs {
            runs: 1,
            out_dir: "x".into(),
            output_frames,
            render_mode,
            render_period_frames: None,
        }
    }

    #[test]
    fn acoustic_refuses_output_frames() {
        let err = output_frames(&MeasureKind::Acoustic(args(Some(240), RenderMode::Cpal)))
            .expect_err("the speaker stream is never resized");
        assert!(err.to_string().contains("cable"), "{err}");
        assert_eq!(
            output_frames(&MeasureKind::Acoustic(args(None, RenderMode::Cpal))).ok(),
            Some(None)
        );
        assert_eq!(
            output_frames(&MeasureKind::Cable(args(Some(240), RenderMode::Cpal))).ok(),
            Some(Some(240))
        );
    }

    #[test]
    fn render_mode_is_for_cable_only_and_without_output_frames() {
        let err = output_frames(&MeasureKind::Acoustic(args(None, RenderMode::Exclusive)))
            .expect_err("the speakers are never opened another way");
        assert!(err.to_string().contains("cable"), "{err}");
        let err = output_frames(&MeasureKind::Cable(args(Some(240), RenderMode::Iac3)))
            .expect_err("--output-frames sizes the cpal stream only");
        assert!(err.to_string().contains("cpal"), "{err}");
        assert_eq!(
            output_frames(&MeasureKind::Cable(args(None, RenderMode::Iac3))).ok(),
            Some(None)
        );
        let mut cpal_period = args(None, RenderMode::Cpal);
        cpal_period.render_period_frames = Some(240);
        let err = output_frames(&MeasureKind::Cable(cpal_period))
            .expect_err("the cpal stream has no period to choose");
        assert!(err.to_string().contains("iac3"), "{err}");
    }

    #[test]
    fn split_summary_takes_median_and_p95_of_each_part() {
        let r = |raw: i64, render: u64, reader: u64| RunResult {
            raw_us: raw,
            adjusted_us: raw - render as i64,
            split: split(0, render, raw as u64, raw as u64 + reader),
        };
        let s = split_summary(&[r(100_000, 40_000, 5_000), r(90_000, 40_000, 7_000)]);
        assert_eq!(s.render, (Some(40.0), Some(40.0)));
        assert_eq!(s.cable, (Some(50.0), Some(60.0)));
        assert_eq!(s.reader, (Some(5.0), Some(7.0)));
        assert_eq!(s.to_reader, (Some(97.0), Some(105.0)));
        assert_eq!(split_summary(&[]).cable, (None, None));
    }

    #[test]
    fn percentile_nearest_rank() {
        let v = [1.0, 2.0, 3.0, 4.0, 5.0];
        assert_eq!(percentile(&v, 0.5), Some(3.0));
        assert_eq!(percentile(&v, 0.95), Some(5.0));
        assert_eq!(percentile(&[], 0.5), None);
    }
}
