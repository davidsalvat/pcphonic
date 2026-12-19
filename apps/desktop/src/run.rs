//! `pcphonic-desktop run`: phone microphone → jitter buffer → "CABLE Input".
//!
//! The audio side is the same for both transports; this module holds it and the phase-1 UDP
//! path (`--transport udp-legacy`, measurement only). The QUIC path is in [`crate::net`].
//!
//! Threads:
//! - **audio** (WASAPI, owned by `cpal`, raised to MMCSS by cpal's `realtime` feature): drains
//!   the ring into the jitter buffer and writes samples ([`Renderer`]). Real-time rules apply.
//! - **net**: phase 1: blocking `recv` (100 ms timeout) → `NetSide::on_datagram`; answers
//!   discovery and sends the clock-sync pings (10/s for 5 s after a phone appears, then 2/s).
//!   Phase 2: the QUIC server's tokio tasks ([`crate::net`]).
//! - **voice** (phase 3, QUIC path only): the engine's voice stage between the net and audio
//!   sides ([`crate::voice`]). The phase-1 path never has it.
//! - **main**: once per second takes the stats, prints a line, appends a CSV row and feeds the
//!   drift estimators; on Ctrl+C stops everything and writes the summary.

use std::fs::{self, File};
use std::io::{BufWriter, Write as _};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, bail};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, OutputCallbackInfo, SampleFormat, SizedSample};
use pcphonic_dsp::voice::{
    Posture, ProfileId, QUIET_SPEECH_DBFS, VoiceCommand, VoiceConfig, lin_to_db,
};
use pcphonic_engine::{
    AudioSide, AutoSwitch, NetEvent, NetSide, ReceiverConfig, Stats, VoiceStage, VoiceStats,
    VoiceWaker, load_f32, receiver, receiver_with_voice,
};
use pcphonic_proto::MicEvent;
use pcphonic_proto::datagram::{event_kind, posture};
use pcphonic_proto::wire::{
    DEFAULT_PORT, MAX_DATAGRAM, MAX_FRAME_SAMPLES, Packet, SAMPLE_RATE, encode,
};
use pcphonic_sync::DriftEstimator;
use pcphonic_transport::legacy::{UdpLink, reply_to_hello};
use rtrb::Producer;
use tracing::{info, warn};

use crate::cli::RunArgs;
use crate::clock::{self, PcClock};
use crate::devices::{self, Direction};
use crate::health::StreamHealth;
use crate::instance::InstanceLock;
use crate::paths::DataDir;
use crate::report::{self, AutoTimeline, Snapshot, VoiceSnapshot};

pub const FRAME_LEN: usize = MAX_FRAME_SAMPLES;
/// Jitter-buffer capacity (and ring size between the net and audio threads), in frames.
pub const CAPACITY_FRAMES: usize = 32;
/// Output samples between sample-level drift corrections (corrects up to ±1 000 ppm).
pub const CORRECTION_INTERVAL: u32 = 1_000;
const RECV_TIMEOUT: Duration = Duration::from_millis(100);
const PING_FAST: Duration = Duration::from_millis(100);
const PING_SLOW: Duration = Duration::from_millis(500);
const FAST_PING_PERIOD: Duration = Duration::from_secs(5);
/// No audio for this long means the phone is gone (it may have died without sending Stop).
pub const SILENT_PHONE_US: u64 = 3_000_000;
/// Without any hello or audio for this long, print [`NO_PHONE_HINT`] once.
const NO_PHONE_HINT_AFTER: Duration = Duration::from_secs(15);
const NO_PHONE_HINT: &str = "No phone yet. Check that this wifi is set to Private and that the \
firewall allows pcphonic-desktop, and that phone and PC are on the same network (not a guest \
network).";
/// `i16` full scale, for the output level.
const OUT_FULL_SCALE: f32 = 32_768.0;
/// The null output pulls this many frames (10 ms) per tick.
const NULL_FRAMES: usize = 480;
/// How often the stats loop wakes between its one-second rows (and feeds the window's meter).
const STATS_TICK: Duration = Duration::from_millis(20);
/// Points kept by the audio and buffer drift estimators (one per second).
const DRIFT_WINDOW: usize = 300;
/// Seconds of points before a drift estimate is shown.
const DRIFT_MIN_POINTS: usize = 10;

/// `NetShared::phone_sensors` bits 0-1: proximity unknown (0), far, near.
const NEAR_MASK: u8 = 0b11;
const NEAR_FAR: u8 = 1;
const NEAR_NEAR: u8 = 2;
/// Bits 2-3: the posture value + 1 (0: unknown).
const POSTURE_SHIFT: u32 = 2;

/// What the network side publishes for the stats loop.
#[derive(Debug)]
pub struct NetShared {
    pub connected: AtomicBool,
    /// Bumped when a phone session starts or ends; the stats loop resets its estimators on change.
    pub session: AtomicU64,
    pub last_audio_us: AtomicU64,
    /// `f64` bits of the clock drift in ppm; NaN when unknown.
    pub clock_drift_bits: AtomicU64,
    /// Round trip of the clock-sync sample in use, or -1.
    pub clock_rtt_us: AtomicI64,
    /// QUIC's own round-trip estimate on the streaming connection, or -1 (CSV comparison only).
    pub quic_rtt_us: AtomicI64,
    /// The pairing code is on screen: the per-second line is not printed (it would scroll the
    /// code away). The CSV is still written.
    pub quiet: AtomicBool,
    /// How the Mic owner's connection reaches this PC, for the window's route icon (written by
    /// the control thread every second): [`crate::route::encode_route`].
    pub route: AtomicU8,
    /// The phone's latest proximity and posture events of this stream, packed (see
    /// [`NetShared::note_phone_event`]), for the window's pocket; 0 when none.
    pub phone_sensors: AtomicU8,
}

impl Default for NetShared {
    fn default() -> Self {
        Self::new()
    }
}

impl NetShared {
    pub fn new() -> Self {
        Self {
            phone_sensors: AtomicU8::new(0),
            route: AtomicU8::new(0),
            connected: AtomicBool::new(false),
            session: AtomicU64::new(0),
            last_audio_us: AtomicU64::new(0),
            clock_drift_bits: AtomicU64::new(f64::NAN.to_bits()),
            clock_rtt_us: AtomicI64::new(-1),
            quic_rtt_us: AtomicI64::new(-1),
            quiet: AtomicBool::new(false),
        }
    }

    /// Takes a phone sensor event (a `MicEvent`, as the voice stage gets it) into
    /// `phone_sensors`: proximity and posture only; anything else, or an unknown value, is
    /// ignored. Written by the QUIC sink only (one writer).
    pub fn note_phone_event(&self, e: &MicEvent) {
        let s = self.phone_sensors.load(Ordering::Relaxed);
        let s = match (e.kind, e.value) {
            (event_kind::PROXIMITY, 0) => (s & !NEAR_MASK) | NEAR_FAR,
            (event_kind::PROXIMITY, 1) => (s & !NEAR_MASK) | NEAR_NEAR,
            (event_kind::POSTURE, v) => match u8::try_from(v) {
                Ok(p @ (posture::HANDHELD | posture::LYING_STILL | posture::MOVING)) => {
                    (s & NEAR_MASK) | ((p + 1) << POSTURE_SHIFT)
                }
                _ => return,
            },
            _ => return,
        };
        self.phone_sensors.store(s, Ordering::Relaxed);
    }

    /// The phone's latest proximity and posture (`None` until an event says).
    pub fn phone_sensors(&self) -> (Option<bool>, Option<Posture>) {
        let s = self.phone_sensors.load(Ordering::Relaxed);
        let near = match s & NEAR_MASK {
            NEAR_FAR => Some(false),
            NEAR_NEAR => Some(true),
            _ => None,
        };
        let posture = match (s >> POSTURE_SHIFT).checked_sub(1) {
            Some(posture::HANDHELD) => Some(Posture::Handheld),
            Some(posture::LYING_STILL) => Some(Posture::LyingStill),
            Some(posture::MOVING) => Some(Posture::Moving),
            _ => None,
        };
        (near, posture)
    }

    /// Publishes the engine's clock-sync state (drift and the round trip of the sample in use).
    pub fn publish_clock(&self, net: &NetSide) {
        let drift = net.clock_drift_ppm().unwrap_or(f64::NAN);
        self.clock_drift_bits
            .store(drift.to_bits(), Ordering::Relaxed);
        let rtt = net.clock_offset_us().map_or(-1, |(_, rtt)| rtt);
        self.clock_rtt_us.store(rtt, Ordering::Relaxed);
    }
}

/// The mute at the output: a linear gain ramp of 10 ms (`rate / 100` samples) toward 0 (muted)
/// or 1, driven by an `AtomicBool` target the window flips. Integer ramp position, so both ends
/// are exact: a muted output is exact zeros and an unmuted one is untouched. No allocation,
/// lock or syscall in [`apply`](Self::apply).
#[derive(Debug)]
pub struct MuteGain {
    target: Arc<AtomicBool>,
    /// Ramp position, `0` (silent) to `len` (full).
    pos: u32,
    len: u32,
}

impl MuteGain {
    /// Starts unmuted.
    pub fn new(rate: u32) -> Self {
        let len = (rate / 100).max(1);
        Self {
            target: Arc::new(AtomicBool::new(false)),
            pos: len,
            len,
        }
    }

    /// The shared target: `true` mutes.
    pub fn target(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.target)
    }

    /// Applies the gain in place. Each sample is scaled by the ramp position before it moves one
    /// step toward the target, so the sample `len` after a mute is the first exact zero.
    pub fn apply(&mut self, samples: &mut [i16]) {
        let muted = self.target.load(Ordering::Relaxed);
        let goal = if muted { 0 } else { self.len };
        if self.pos == goal {
            if muted {
                samples.fill(0);
            }
            return;
        }
        let len = i64::from(self.len);
        for s in samples {
            // |s| <= 32768 and pos <= len: the product fits an i64 with room, and the quotient
            // is never larger than |s|.
            *s = (i64::from(*s) * i64::from(self.pos) / len) as i16;
            if self.pos < goal {
                self.pos += 1;
            } else if self.pos > goal {
                self.pos -= 1;
            }
        }
    }
}

/// Audio-callback state: the engine's audio half plus a preallocated mono scratch buffer.
pub struct Renderer {
    audio: AudioSide,
    mono: Box<[i16]>,
    channels: usize,
    rate: u32,
    health: Arc<StreamHealth>,
    mute: MuteGain,
}

impl Renderer {
    /// `max_frames` sizes the scratch buffer (callbacks larger than it are split in chunks).
    pub fn new(
        audio: AudioSide,
        channels: usize,
        rate: u32,
        max_frames: usize,
        health: Arc<StreamHealth>,
    ) -> Self {
        Self {
            audio,
            mono: vec![0; max_frames.max(1)].into_boxed_slice(),
            channels: channels.max(1),
            rate,
            health,
            mute: MuteGain::new(rate),
        }
    }

    /// The mute target: `true` fades what is rendered to silence in 10 ms, `false` back up.
    pub fn mute_target(&self) -> Arc<AtomicBool> {
        self.mute.target()
    }

    /// cpal entry point. Real-time safe: no allocation, lock, log or I/O.
    fn on_callback<T>(&mut self, out: &mut [T], info: &OutputCallbackInfo)
    where
        T: SizedSample + FromSample<i16>,
    {
        let ts = info.timestamp();
        let callback_us = clock::instant_us(ts.callback);
        self.health
            .on_callback_at(out.len() / self.channels, callback_us);
        let latency_us = clock::instant_us(ts.playback).saturating_sub(callback_us);
        self.render(out, callback_us, latency_us);
    }

    /// Fills an interleaved buffer. `callback_us` is when its first frame is handed to the
    /// device (PC clock) and `latency_us` what the device adds after that (`playback − callback`).
    /// The mono stream goes to every channel. Bounded work, no allocation.
    pub fn render<T>(&mut self, out: &mut [T], callback_us: u64, latency_us: u64)
    where
        T: SizedSample + FromSample<i16>,
    {
        let ch = self.channels;
        let mut done: u64 = 0;
        // Sum of squares of what is written (the voice meter).
        let mut energy = 0.0f32;
        for chunk in out.chunks_mut(self.mono.len() * ch) {
            let frames = chunk.len() / ch;
            let mono = &mut self.mono[..frames];
            let device_us = callback_us + clock::frames_us(done, self.rate);
            self.audio.fill(mono, device_us, latency_us);
            self.mute.apply(mono);
            for (frame, &s) in chunk.chunks_exact_mut(ch).zip(mono.iter()) {
                let f = f32::from(s);
                energy += f * f;
                let v = T::from_sample(s);
                for x in frame {
                    *x = v;
                }
            }
            done += frames as u64;
        }
        if done > 0 {
            self.health
                .raise_out_level((energy / done as f32).sqrt() / OUT_FULL_SCALE);
        }
    }
}

/// The VB-CABLE devices, checked before anything is opened.
pub struct Devices {
    out_dev: cpal::Device,
    pub out_name: String,
    out_mix: cpal::SupportedStreamConfig,
    pub cap_name: String,
    /// "CABLE Output": `run` only names it; `soak` records from it.
    pub cap_dev: cpal::Device,
    pub cap_mix: cpal::SupportedStreamConfig,
}

/// Step 1 of `run`/`pair`: VB-CABLE present at 48 kHz on both ends. A setup problem is a
/// [`devices::SetupError`] (exit code 2) before any lock, socket or stream is opened.
pub fn check_devices() -> anyhow::Result<Devices> {
    let host = cpal::default_host();
    let outputs = devices::list(&host, Direction::Output)?;
    let out_name = devices::cable_playback(&devices::names(&outputs))?.to_owned();
    let inputs = devices::list(&host, Direction::Input)?;
    let cap_name = devices::cable_capture(&devices::names(&inputs))?.to_owned();
    let out_dev =
        devices::take(outputs, &out_name).context("the VB-CABLE playback device disappeared")?;
    let out_mix = devices::mix_config(&out_dev, Direction::Output)?;
    devices::check_rate(&out_name, out_mix.sample_rate())?;
    let cap_dev =
        devices::take(inputs, &cap_name).context("the VB-CABLE recording device disappeared")?;
    let cap_mix = devices::mix_config(&cap_dev, Direction::Input)?;
    devices::check_rate(&cap_name, cap_mix.sample_rate())?;
    Ok(Devices {
        out_dev,
        out_name,
        out_mix,
        cap_name,
        cap_dev,
        cap_mix,
    })
}

/// The receiver for `args`: the network and audio halves, and the voice stage between them
/// when `voice` is `Some` (spec §3).
pub struct Engine {
    pub net: NetSide,
    pub audio: AudioSide,
    pub stats: Arc<Stats>,
    pub voice: Option<VoiceParts>,
}

/// What the voice thread and the console key need.
pub struct VoiceParts {
    pub stage: VoiceStage,
    pub waker: Arc<VoiceWaker>,
    pub commands: Producer<VoiceCommand>,
}

/// The receiver for `args`, with the voice stage when `voice` is `Some` (its automatic profile
/// on with `--voice auto`).
pub fn engine(args: &RunArgs, voice: Option<VoiceConfig>) -> anyhow::Result<Engine> {
    if args.frame_ms != 10 {
        bail!("only 10 ms frames are supported");
    }
    let cfg = ReceiverConfig {
        frame_len: FRAME_LEN,
        target_frames: usize::from(args.target_frames),
        capacity_frames: CAPACITY_FRAMES,
        correction_interval: CORRECTION_INTERVAL,
    };
    Ok(match voice {
        None => {
            let (net, audio, stats) = receiver(cfg);
            Engine {
                net,
                audio,
                stats,
                voice: None,
            }
        }
        Some(v) => {
            let mut p = receiver_with_voice(cfg, v);
            // `--voice auto`: the phone's sensors choose the profile (spec §8 3b.3).
            p.voice.set_auto(args.voice.is_auto());
            Engine {
                net: p.net,
                audio: p.audio,
                stats: p.stats,
                voice: Some(VoiceParts {
                    stage: p.voice,
                    waker: p.waker,
                    commands: p.commands,
                }),
            }
        }
    })
}

/// The running output (VB-CABLE, or the null sink) and the PC clock anchored to it.
pub struct Output {
    sink: Sink,
    pub stream_cfg: cpal::StreamConfig,
    pub health: Arc<StreamHealth>,
    pub clock: PcClock,
    /// The mute target the renderer follows (`true` mutes, with a 10 ms fade).
    pub mute: Arc<AtomicBool>,
    /// For the session JSON: the device played into, and its sample format.
    pub device_name: String,
    pub format: String,
}

/// What plays the audio side. Dropping it stops it.
enum Sink {
    Cable(#[expect(dead_code, reason = "held to keep the stream playing")] cpal::Stream),
    Null(#[expect(dead_code, reason = "held to keep the pulling thread running")] NullSink),
}

/// The `pcphonic-null-out` thread: pulls the audio side every 10 ms at 48 kHz like a device
/// would, and throws the samples away. No audio device is opened (tests, CI without VB-CABLE).
struct NullSink {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for NullSink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take()
            && t.join().is_err()
        {
            warn!("the null output thread panicked");
        }
    }
}

/// Starts the null output: the real [`Renderer`] (mono, 480 frames every 10 ms) into a buffer
/// nobody plays. Its clock is anchored at 1 s (there is no device clock to follow).
pub fn open_null(audio: AudioSide) -> anyhow::Result<Output> {
    let health = Arc::new(StreamHealth::default());
    let clock = PcClock::anchored(cpal::StreamInstant::new(1, 0));
    let mut renderer = Renderer::new(audio, 1, SAMPLE_RATE, NULL_FRAMES, Arc::clone(&health));
    let mute = renderer.mute_target();
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let stop = Arc::clone(&stop);
        let health = Arc::clone(&health);
        thread::Builder::new()
            .name("pcphonic-null-out".into())
            .spawn(move || {
                let mut buf = vec![0.0f32; NULL_FRAMES];
                let period = Duration::from_millis(10);
                let mut next = Instant::now();
                while !stop.load(Ordering::Relaxed) {
                    let now_us = clock.now_us();
                    health.on_callback_at(NULL_FRAMES, now_us);
                    renderer.render(&mut buf, now_us, 0);
                    next += period;
                    let now = Instant::now();
                    if next > now {
                        thread::sleep(next - now);
                    } else {
                        // Fell behind (a busy test machine): start the pace again from now.
                        next = now;
                    }
                }
            })
            .context("cannot start the null output")?
    };
    Ok(Output {
        sink: Sink::Null(NullSink {
            stop,
            thread: Some(thread),
        }),
        stream_cfg: cpal::StreamConfig {
            channels: 1,
            sample_rate: SAMPLE_RATE,
            buffer_size: cpal::BufferSize::Fixed(NULL_FRAMES as u32),
        },
        health,
        clock,
        mute,
        device_name: "none (null output)".to_owned(),
        format: "f32".to_owned(),
    })
}

/// Opens and starts the output stream on "CABLE Input" (never another device), logs it and
/// waits for its first callbacks. `print`: say its sizes on the console.
pub fn start_output(
    devs: &Devices,
    audio: AudioSide,
    args: &RunArgs,
    print: bool,
) -> anyhow::Result<Output> {
    let output = open_output(devs, audio, args.output_frames)?;
    info!(
        device = %devs.out_name,
        channels = output.stream_cfg.channels,
        format = %devs.out_mix.sample_format(),
        buffer = ?output.stream_cfg.buffer_size,
        target_frames = args.target_frames,
        "playing into VB-CABLE; Discord should use \"{}\" as its microphone",
        devs.cap_name
    );
    output.health.wait_for_callbacks(Duration::from_secs(1));
    if print {
        println!("VB-CABLE output: {}", output.health.sizes_text());
    }
    Ok(output)
}

/// Opens and starts the real [`Renderer`] on "CABLE Input" (never another device), with
/// `output_frames` requested instead of the default when given (experiment E1).
pub fn open_output(
    devs: &Devices,
    audio: AudioSide,
    output_frames: Option<u32>,
) -> anyhow::Result<Output> {
    let stream_cfg = devices::config_with_frames(&devs.out_mix, output_frames);
    let health = Arc::new(StreamHealth::default());
    let renderer = Renderer::new(
        audio,
        usize::from(stream_cfg.channels),
        SAMPLE_RATE,
        devices::scratch_frames(&stream_cfg),
        Arc::clone(&health),
    );
    let mute = renderer.mute_target();
    let stream = build_output(
        &devs.out_dev,
        &stream_cfg,
        devs.out_mix.sample_format(),
        renderer,
        &health,
    )?;
    stream
        .play()
        .context("cannot start the VB-CABLE output stream")?;
    let clock = PcClock::anchored(stream.now());
    Ok(Output {
        sink: Sink::Cable(stream),
        stream_cfg,
        health,
        clock,
        mute,
        device_name: devs.out_name.clone(),
        format: devs.out_mix.sample_format().to_string(),
    })
}

/// The per-second CSV of a session.
pub struct Recording {
    csv: BufWriter<File>,
    csv_path: PathBuf,
    stamp: String,
    started: Instant,
    /// The voice chain of the session (`None`: no voice stage).
    voice: Option<VoiceConfig>,
    /// The automatic profile's switches (`None`: the automatic profile is off).
    auto: Option<AutoTimeline>,
    /// Whether the automatic profile is on.
    auto_on: bool,
    /// The voice checks raised during the session ([`VoiceChecks::seen`]).
    voice_checks: Vec<&'static str>,
}

impl Recording {
    /// `auto`: the voice stage chooses the profile itself (only with `voice`).
    pub fn start(
        out_dir: &std::path::Path,
        voice: Option<VoiceConfig>,
        auto: bool,
    ) -> anyhow::Result<Self> {
        fs::create_dir_all(out_dir)
            .with_context(|| format!("cannot create {}", out_dir.display()))?;
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let stamp = report::utc_stamp(unix);
        let csv_path = out_dir.join(format!("{stamp}.csv"));
        let mut csv = BufWriter::new(
            File::create(&csv_path)
                .with_context(|| format!("cannot create {}", csv_path.display()))?,
        );
        writeln!(csv, "{}", report::CSV_HEADER)?;
        info!("per-second rows go to {}", csv_path.display());
        Ok(Self {
            csv,
            csv_path,
            stamp,
            started: Instant::now(),
            voice,
            voice_checks: Vec::new(),
            auto: None,
            auto_on: auto && voice.is_some(),
        })
    }

    /// The stats loop on this thread until `stop` or the output stream dies (it sets `stop` in
    /// the second case so the network side ends too). Prints the per-second line and writes the
    /// CSV row; `observer` sees every tick and row.
    pub fn record(
        &mut self,
        stats: &Stats,
        shared: &NetShared,
        health: &StreamHealth,
        clock: PcClock,
        stop: &AtomicBool,
        observer: &mut dyn StatsObserver,
    ) -> anyhow::Result<Vec<Snapshot>> {
        let (rows, voice_checks) = stats_loop(
            &StatsInputs {
                stats,
                shared,
                health,
                clock,
                started: self.started,
            },
            stop,
            Some(&mut self.csv as &mut dyn std::io::Write),
            observer,
        )?;
        self.voice_checks = voice_checks;
        if self.auto_on {
            // The session started `started.elapsed()` ago on the PC clock of the switch log.
            let start_us = session_start_us(clock, self.started);
            let (log, total) = stats.voice.auto_switch_log();
            self.auto = Some(report::auto_timeline(&log, total, start_us));
        }
        Ok(rows)
    }

    /// Stops the output, prints the summary and writes the session JSON. `transport` describes
    /// the connection in the JSON's config.
    pub fn finish(
        mut self,
        args: &RunArgs,
        output: Output,
        rows: &[Snapshot],
        transport: serde_json::Value,
    ) -> anyhow::Result<()> {
        let Output {
            sink,
            stream_cfg,
            health,
            device_name,
            format,
            ..
        } = output;
        let fatal = health.fatal();
        drop(sink);
        self.csv.flush()?;
        let seconds = self.started.elapsed().as_secs_f64();
        let summary = report::summarize(rows, seconds, u64::from(args.target_frames));
        println!("{}", report::summary_text(&summary));
        let json_path = args.out_dir.join(format!("{}.json", self.stamp));
        let json = serde_json::json!({
            "kind": "run",
            "started_utc": self.stamp,
            "config": {
                "frame_ms": args.frame_ms,
                "target_frames": args.target_frames,
                "capacity_frames": CAPACITY_FRAMES,
                "correction_interval": CORRECTION_INTERVAL,
                "output_device": device_name,
                "output_channels": stream_cfg.channels,
                "output_format": format,
                "output_buffer": format!("{:?}", stream_cfg.buffer_size),
                "output_ring_frames": health.ring_frames(),
                "output_callback_frames": health.callback_frames(),
                "transport": transport,
                "pose_wanted": args.pose_wanted,
            },
            "audio_stream_errors": health.errors(),
            "realtime_denied": health.realtime_denied(),
            "stopped_by": fatal.map_or_else(
                || "ctrl+c".to_owned(),
                |k| format!("output stream error: {k}"),
            ),
            "summary": summary,
            "voice": report::voice_summary(rows, self.voice, self.auto.as_ref()),
            "voice_checks": self.voice_checks,
        });
        fs::write(&json_path, serde_json::to_string_pretty(&json)?)
            .with_context(|| format!("cannot write {}", json_path.display()))?;
        println!(
            "Wrote {} and {}",
            self.csv_path.display(),
            json_path.display()
        );
        if let Some(kind) = fatal {
            bail!("the VB-CABLE output stopped ({kind})");
        }
        Ok(())
    }
}

/// The phase-1 path (`--transport udp-legacy`): plain UDP, no pairing, no encryption. Kept only
/// to compare latencies until task 8b.
pub fn run_legacy(args: &RunArgs, dir: &DataDir, stop: &Arc<AtomicBool>) -> anyhow::Result<()> {
    // 1. Devices first: a setup problem exits with code 2 before anything is opened.
    let devs = check_devices()?;
    let _instance = InstanceLock::acquire(dir)?;

    // 2. Engine and socket. A measurement path: never the voice stage (spec §12.7).
    let Engine {
        net, audio, stats, ..
    } = engine(args, None)?;
    let link = UdpLink::bind(args.port).with_context(|| {
        format!(
            "cannot listen on UDP port {}: is another program using it?",
            args.port
        )
    })?;
    if args.port != DEFAULT_PORT {
        warn!("not the default port: the phone only looks for {DEFAULT_PORT}");
    }

    // 3. Output stream on VB-CABLE.
    let output = start_output(&devs, audio, args, true)?;

    // 4. Net thread.
    let shared = Arc::new(NetShared::new());
    let net_thread = {
        let shared = Arc::clone(&shared);
        let stop = Arc::clone(stop);
        let pc_clock = output.clock;
        thread::Builder::new()
            .name("pcphonic-net".into())
            .spawn(move || net_loop(net, &link, pc_clock, &shared, &stop))
            .context("cannot start the network thread")?
    };

    // 5. Stats loop on this thread until Ctrl+C.
    let mut rec = Recording::start(&args.out_dir, None, false)?;
    let rows = rec.record(
        &stats,
        &shared,
        &output.health,
        output.clock,
        stop,
        &mut NoObserver,
    )?;

    // 6. Shutdown.
    if net_thread.join().is_err() {
        warn!("the network thread panicked");
    }
    rec.finish(
        args,
        output,
        &rows,
        serde_json::json!({ "kind": "udp-legacy" }),
    )
}

fn build_output(
    device: &cpal::Device,
    cfg: &cpal::StreamConfig,
    format: SampleFormat,
    renderer: Renderer,
    health: &Arc<StreamHealth>,
) -> anyhow::Result<cpal::Stream> {
    fn build<T>(
        device: &cpal::Device,
        cfg: &cpal::StreamConfig,
        mut renderer: Renderer,
        health: Arc<StreamHealth>,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: SizedSample + FromSample<i16>,
    {
        device.build_output_stream::<T, _, _>(
            *cfg,
            move |out, info| renderer.on_callback(out, info),
            // Runs on the audio thread: atomics only, the stats loop reports.
            move |err| health.on_error(err.kind()),
            None,
        )
    }
    let health = Arc::clone(health);
    let stream = match format {
        SampleFormat::F32 => build::<f32>(device, cfg, renderer, health),
        SampleFormat::F64 => build::<f64>(device, cfg, renderer, health),
        SampleFormat::I16 => build::<i16>(device, cfg, renderer, health),
        SampleFormat::I32 => build::<i32>(device, cfg, renderer, health),
        SampleFormat::I24 => build::<cpal::I24>(device, cfg, renderer, health),
        other => bail!("VB-CABLE uses an unsupported sample format ({other})"),
    };
    stream.context("cannot open the VB-CABLE output stream")
}

/// The network thread. Never logs addresses, session ids or the phone's name.
fn net_loop(
    mut net: NetSide,
    link: &UdpLink,
    clock: PcClock,
    shared: &NetShared,
    stop: &AtomicBool,
) {
    let mut buf = [0u8; MAX_DATAGRAM];
    let mut ping = [0u8; MAX_DATAGRAM];
    let mut peer: Option<SocketAddr> = None;
    let mut session: Option<u64> = None;
    let mut fast_until = Instant::now();
    let mut next_ping = Instant::now();
    // Audio arrived since the last session start or end; `last_audio` is its PC time.
    let mut streaming = false;
    let mut last_audio: u64 = 0;
    let started = Instant::now();
    let mut heard_phone = false;
    let mut hinted = false;
    while !stop.load(Ordering::Relaxed) {
        let timeout = if peer.is_some() {
            next_ping
                .saturating_duration_since(Instant::now())
                .min(RECV_TIMEOUT)
        } else {
            RECV_TIMEOUT
        };
        match link.recv(&mut buf, timeout) {
            Ok(Some((n, from))) => {
                let arrival = clock.now_us();
                match net.on_datagram(&buf[..n], arrival) {
                    NetEvent::Hello { session_id } => {
                        heard_phone = true;
                        if session != Some(session_id) {
                            net.new_session(session_id);
                            session = Some(session_id);
                            shared.session.fetch_add(1, Ordering::Relaxed);
                            fast_until = Instant::now() + FAST_PING_PERIOD;
                            next_ping = Instant::now();
                            info!("phone connected");
                        }
                        peer = Some(from);
                        shared.connected.store(true, Ordering::Relaxed);
                        if let Err(e) = reply_to_hello(link, from, session_id) {
                            warn!("cannot answer the phone's discovery: {e}");
                        }
                    }
                    NetEvent::Audio => {
                        heard_phone = true;
                        streaming = true;
                        last_audio = arrival;
                        shared.last_audio_us.store(arrival, Ordering::Relaxed);
                        if peer.is_none() {
                            // The phone kept streaming across a PC restart: no hello comes.
                            peer = Some(from);
                            fast_until = Instant::now() + FAST_PING_PERIOD;
                            next_ping = Instant::now();
                            info!("phone audio arriving");
                        }
                        shared.connected.store(true, Ordering::Relaxed);
                    }
                    NetEvent::Stop { session_id } => {
                        if accepts_stop(peer, session, from, session_id) {
                            end_phone_session(&mut net, shared);
                            streaming = false;
                            peer = None;
                            session = None;
                            info!("phone stopped");
                        }
                    }
                    NetEvent::Pong | NetEvent::MicEvent | NetEvent::Ignored => {}
                }
            }
            Ok(None) => {}
            Err(e) => {
                warn!("network receive error: {e}");
                thread::sleep(Duration::from_millis(50));
            }
        }

        // The phone may die or leave the network without sending Stop. The session id is kept:
        // the same phone can come back with it.
        if streaming && clock.now_us().saturating_sub(last_audio) >= SILENT_PHONE_US {
            end_phone_session(&mut net, shared);
            streaming = false;
            peer = None;
            info!("phone went silent");
        }

        if !heard_phone && !hinted && started.elapsed() >= NO_PHONE_HINT_AFTER {
            hinted = true;
            println!("{NO_PHONE_HINT}");
        }

        if let Some(to) = peer
            && Instant::now() >= next_ping
        {
            let n = net.make_ping(clock.now_us(), &mut ping);
            if n > 0
                && let Err(e) = link.send_to(&ping[..n], to)
            {
                warn!("cannot send a clock-sync ping: {e}");
            }
            let every = if Instant::now() < fast_until {
                PING_FAST
            } else {
                PING_SLOW
            };
            next_ping = Instant::now() + every;
        }

        shared.publish_clock(&net);
    }

    // Ctrl+C: tell the phone (best effort) so it goes back to searching at once.
    if let (Some(to), Some(session_id)) = (peer, session) {
        let n = encode(&Packet::Stop { session_id }, &mut ping).unwrap_or(0);
        if n > 0
            && let Err(e) = link.send_to(&ping[..n], to)
        {
            warn!("cannot tell the phone to stop: {e}");
        }
    }
}

/// The phone stopped or went silent: the engine stops playing and counting, and the stats loop
/// starts its estimators over (a returning phone must not stretch them across the gap).
pub fn end_phone_session(net: &mut NetSide, shared: &NetShared) {
    net.end_session();
    shared.connected.store(false, Ordering::Relaxed);
    shared.session.fetch_add(1, Ordering::Relaxed);
}

/// A `Stop` ends the session only when it comes from the phone being played and names its
/// session (a stale or foreign datagram must not cut the audio).
fn accepts_stop(
    peer: Option<SocketAddr>,
    session: Option<u64>,
    from: SocketAddr,
    session_id: u64,
) -> bool {
    peer == Some(from) && session == Some(session_id)
}

/// Least-squares drift with a minimum number of points before it reports.
struct Drift {
    est: DriftEstimator,
    points: usize,
}

impl Drift {
    fn new() -> Self {
        Self {
            est: DriftEstimator::new(DRIFT_WINDOW),
            points: 0,
        }
    }

    fn push(&mut self, t_us: u64, value_us: i64) {
        self.est.push(t_us as i64, value_us);
        self.points += 1;
    }

    fn ppm(&self) -> Option<f64> {
        if self.points < DRIFT_MIN_POINTS {
            None
        } else {
            self.est.ppm()
        }
    }
}

/// Cumulative counters, for per-interval deltas.
#[derive(Debug, Default, Clone, Copy)]
struct Counters {
    received: u64,
    lost: u64,
    late: u64,
    duplicate: u64,
    silence_frames: u64,
    frames_shed: u64,
    frames_skipped_quiet: u64,
    resyncs: u64,
    samples_dropped: u64,
    samples_duplicated: u64,
    ignored: u64,
    ring_full: u64,
}

impl Counters {
    fn read(s: &Stats) -> Self {
        let r = |a: &AtomicU64| a.load(Ordering::Relaxed);
        Self {
            received: r(&s.received),
            lost: r(&s.lost),
            late: r(&s.late),
            duplicate: r(&s.duplicate),
            silence_frames: r(&s.silence_frames),
            frames_shed: r(&s.frames_shed),
            frames_skipped_quiet: r(&s.frames_skipped_quiet),
            resyncs: r(&s.resyncs),
            samples_dropped: r(&s.samples_dropped),
            samples_duplicated: r(&s.samples_duplicated),
            ignored: r(&s.ignored),
            ring_full: r(&s.ring_full),
        }
    }
}

/// The voice stage's cumulative counters, for per-interval deltas.
#[derive(Debug, Default, Clone, Copy)]
struct VoiceCounters {
    in_clips: u64,
    bypassed: u64,
    short: u64,
    late: u64,
    concealed: u64,
    gap_resets: u64,
    restarts: u64,
    ring_full: u64,
    saturated: u64,
    events: u64,
    non_finite: u64,
}

impl VoiceCounters {
    fn read(v: &VoiceStats) -> Self {
        let r = |a: &AtomicU64| a.load(Ordering::Relaxed);
        Self {
            in_clips: r(&v.in_clips),
            bypassed: r(&v.bypassed),
            short: r(&v.short),
            late: r(&v.late),
            concealed: r(&v.concealed),
            gap_resets: r(&v.gap_resets),
            restarts: r(&v.restarts),
            ring_full: r(&v.ring_full),
            saturated: r(&v.saturated),
            events: r(&v.events),
            non_finite: r(&v.non_finite),
        }
    }
}

/// One interval of the voice stage: takes its peak and histograms (they start over), reads its
/// gauges, and the counters since `prev` (which moves to now).
fn voice_snapshot(v: &VoiceStats, prev: &mut VoiceCounters) -> VoiceSnapshot {
    let now = VoiceCounters::read(v);
    let process = v.process.take();
    let wake = v.wake.take();
    let snap = VoiceSnapshot {
        in_peak_dbfs: lin_to_db(v.take_in_peak()),
        in_rms_dbfs: load_f32(&v.in_rms_dbfs),
        in_clips: now.in_clips - prev.in_clips,
        vad: load_f32(&v.vad),
        gain_db: load_f32(&v.gain_db),
        deess_gr_db: load_f32(&v.deesser_gr_db),
        comp_gr_db: load_f32(&v.comp_gr_db),
        lim_gr_db: load_f32(&v.limiter_gr_db),
        out_lufs_s: load_f32(&v.out_lufs_s),
        proc_p99_us: process.p99_us,
        proc_max_us: process.max_us,
        wake_p99_us: wake.p99_us,
        bypassed: now.bypassed - prev.bypassed,
        short: now.short - prev.short,
        late: now.late - prev.late,
        concealed: now.concealed - prev.concealed,
        gap_resets: now.gap_resets - prev.gap_resets,
        restarts: now.restarts - prev.restarts,
        ring_full: now.ring_full - prev.ring_full,
        saturated: now.saturated - prev.saturated,
        delay_us: v.delay_us.load(Ordering::Relaxed),
        profile: v.profile(),
        events: now.events - prev.events,
        non_finite: now.non_finite - prev.non_finite,
        speech_rms_dbfs: load_f32(&v.speech_rms_dbfs_1s),
    };
    *prev = now;
    snap
}

/// The next length of a run of problem seconds (spec §8, 3a.7): a second without speech
/// (`None`) leaves it as it is, a fine second (`Some(false)`) ends it, a problem second
/// (`Some(true)`) adds one.
pub fn next_streak(streak: u32, second: Option<bool>) -> u32 {
    match second {
        None => streak,
        Some(false) => 0,
        Some(true) => streak.saturating_add(1),
    }
}

/// A larger share of clipped input samples in that speech makes a clipping second (0.1 %).
const CLIPPING_RATIO: f32 = 0.001;

/// The voice checks of a session (`voice_quiet`, `voice_clipping`): the runs of problem seconds,
/// the problems currently raised and every problem raised so far.
#[derive(Debug, Default)]
pub struct VoiceChecks {
    quiet_secs: u32,
    clipping_secs: u32,
    raised: Vec<&'static str>,
    seen: Vec<&'static str>,
}

impl VoiceChecks {
    /// One second of the voice stage: `speech` is its speech level (dBFS) and clipped share
    /// over the last second, each NaN when there was no speech, or `None` when no phone is
    /// sending (the runs start over). `profile` is the profile in effect: speech quieter than
    /// [`QUIET_SPEECH_DBFS`] (the automatic profile's own threshold) makes a quiet second,
    /// except in Far, the profile for quiet speech on a table, where the second is fine (spec
    /// §8 3a.7, final review I1). Returns the problems raised this second: each one once per
    /// run.
    pub fn second(
        &mut self,
        speech: Option<(f32, f32)>,
        profile: Option<ProfileId>,
    ) -> Vec<&'static str> {
        let Some((level, clip_ratio)) = speech else {
            *self = Self {
                seen: std::mem::take(&mut self.seen),
                ..Self::default()
            };
            return Vec::new();
        };
        // NaN: no speech that second.
        let finite = |v: f32| v.is_finite().then_some(v);
        self.quiet_secs = next_streak(
            self.quiet_secs,
            finite(level).map(|l| l < QUIET_SPEECH_DBFS && profile != Some(ProfileId::Far)),
        );
        self.clipping_secs = next_streak(
            self.clipping_secs,
            finite(clip_ratio).map(|r| r > CLIPPING_RATIO),
        );
        let ctx = pcphonic_diagnostics::Context {
            voice_quiet_secs: Some(self.quiet_secs),
            voice_clipping_secs: Some(self.clipping_secs),
            ..Default::default()
        };
        let now: Vec<&'static str> = pcphonic_diagnostics::run_all(&ctx)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let new: Vec<&'static str> = now
            .iter()
            .copied()
            .filter(|id| !self.raised.contains(id))
            .collect();
        for id in &new {
            if !self.seen.contains(id) {
                self.seen.push(id);
            }
        }
        self.raised = now;
        new
    }

    /// Every problem raised in the session, in the order first raised.
    pub fn seen(&self) -> &[&'static str] {
        &self.seen
    }
}

/// The stats loop's per-session state: counters at the session start and the two audio drift
/// estimators. Starts over whenever `NetShared::session` changes (a new phone session, or the
/// current one ending), so no estimate spans a gap without audio.
struct Estimators {
    session: u64,
    base: Counters,
    audio_drift: Drift,
    buffer_drift: Drift,
    /// `Stats::stream_frames` at the last audio-drift point, to see the stream restart.
    last_stream_frames: u64,
}

impl Estimators {
    fn new(shared: &NetShared, now: Counters) -> Self {
        Self {
            session: shared.session.load(Ordering::Relaxed),
            base: now,
            audio_drift: Drift::new(),
            buffer_drift: Drift::new(),
            last_stream_frames: 0,
        }
    }

    /// Adds a point of the phone's audio clock against the PC: the audio the phone produced
    /// (its sequence numbers, `stream_frames`) minus PC time. Loss, late frames and underruns
    /// do not distort it. A stream that restarts (count falls back) starts the estimate over.
    fn push_audio(&mut self, now_us: u64, stream_frames: u64) {
        if stream_frames < self.last_stream_frames {
            self.audio_drift = Drift::new();
        }
        self.last_stream_frames = stream_frames;
        if stream_frames == 0 {
            return;
        }
        let produced_us = clock::frames_us(stream_frames * FRAME_LEN as u64, SAMPLE_RATE);
        self.audio_drift
            .push(now_us, produced_us as i64 - now_us as i64);
    }

    /// Starts over if the session changed; returns whether it did.
    fn sync(&mut self, shared: &NetShared, now: Counters) -> bool {
        let s = shared.session.load(Ordering::Relaxed);
        if s == self.session {
            return false;
        }
        *self = Self {
            session: s,
            base: now,
            audio_drift: Drift::new(),
            buffer_drift: Drift::new(),
            last_stream_frames: 0,
        };
        true
    }
}

/// The automatic switches of `log` (the stage's last ones, `total` in all) that came after the
/// first `seen`: its tail, at most all of it.
fn new_auto_switches(log: &[AutoSwitch], total: u64, seen: u64) -> &[AutoSwitch] {
    let new = usize::try_from(total.saturating_sub(seen)).unwrap_or(usize::MAX);
    &log[log.len().saturating_sub(new)..]
}

/// When the session that started `started.elapsed()` ago began, on `clock` (the switch log's
/// clock), us.
fn session_start_us(clock: PcClock, started: Instant) -> u64 {
    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    clock.now_us().saturating_sub(elapsed_us)
}

/// Sees the stats loop: every tick (about 50 a second) and every one-second row. Runs on the
/// stats thread, never on an audio or voice thread.
pub trait StatsObserver {
    /// Between rows, every [`STATS_TICK`], and once more when the output dies.
    fn tick(&mut self, stats: &Stats, shared: &NetShared, health: &StreamHealth, now_us: u64);
    /// A one-second row.
    fn second(&mut self, row: &Snapshot);
}

/// Sees nothing (the console paths that have no window).
pub struct NoObserver;

impl StatsObserver for NoObserver {
    fn tick(&mut self, _: &Stats, _: &NetShared, _: &StreamHealth, _: u64) {}
    fn second(&mut self, _: &Snapshot) {}
}

/// What the stats loop reads.
pub struct StatsInputs<'a> {
    pub stats: &'a Stats,
    pub shared: &'a NetShared,
    pub health: &'a StreamHealth,
    pub clock: PcClock,
    /// When the session started (the rows' `elapsed_s`).
    pub started: Instant,
}

/// The stats loop without the console (the desktop app): no line printed, no CSV, no rows
/// kept; only `observer` sees the stats. Until `stop` or the output dies (then it sets `stop`).
pub fn watch(
    inputs: &StatsInputs<'_>,
    stop: &AtomicBool,
    observer: &mut dyn StatsObserver,
) -> anyhow::Result<()> {
    stats_loop(inputs, stop, None, observer).map(|_| ())
}

/// The stats loop. `csv`: the console's session record (the per-second line printed, the CSV row
/// written and the rows kept for the summary); `None` keeps nothing and prints nothing.
fn stats_loop(
    inputs: &StatsInputs<'_>,
    stop: &AtomicBool,
    mut csv: Option<&mut dyn std::io::Write>,
    observer: &mut dyn StatsObserver,
) -> anyhow::Result<(Vec<Snapshot>, Vec<&'static str>)> {
    let StatsInputs {
        stats,
        shared,
        health,
        clock,
        started,
    } = *inputs;
    let console = csv.is_some();
    let mut rows = Vec::new();
    let mut checks = VoiceChecks::default();
    let mut prev = Counters::read(stats);
    let mut prev_voice = VoiceCounters::read(&stats.voice);
    // Automatic switches already printed, and the session's start on the switch log's clock.
    let mut switches_seen = stats.voice.auto_switches.load(Ordering::Acquire);
    let start_us = session_start_us(clock, started);
    // The voice stage publishes its fixed delay (48 or 528 samples) when it is built; 0 without it.
    let voice = stats.voice.delay_us.load(Ordering::Relaxed) > 0;
    let mut est = Estimators::new(shared, prev);
    let mut reported_errors = 0;
    let mut realtime_reported = false;
    let mut next = Instant::now() + Duration::from_secs(1);
    while !stop.load(Ordering::Relaxed) {
        observer.tick(stats, shared, health, clock.now_us());
        if let Some(kind) = health.fatal() {
            // cpal's stream loop has ended: nothing will play any more. The network side ends
            // too.
            warn!("the VB-CABLE output stopped ({kind}); ending the session");
            stop.store(true, Ordering::Relaxed);
            break;
        }
        if Instant::now() < next {
            thread::sleep(STATS_TICK);
            continue;
        }
        next += Duration::from_secs(1);

        let now = Counters::read(stats);
        let now_us = clock.now_us();
        est.sync(shared, now);
        let last_audio = shared.last_audio_us.load(Ordering::Relaxed);
        let connected = shared.connected.load(Ordering::Relaxed)
            && now_us.saturating_sub(last_audio) < SILENT_PHONE_US;
        let depth = stats.depth_frames.load(Ordering::Relaxed);
        if connected && now.received > est.base.received {
            est.push_audio(now_us, stats.stream_frames.load(Ordering::Relaxed));
            // Phone audio clock vs VB-CABLE: buffer growth plus samples dropped minus repeated.
            let surplus = (depth * FRAME_LEN as u64
                + (now.samples_dropped - est.base.samples_dropped))
                as i64
                - (now.samples_duplicated - est.base.samples_duplicated) as i64;
            let surplus_us = surplus * 1_000_000 / i64::from(SAMPLE_RATE);
            est.buffer_drift.push(now_us, surplus_us);
        }

        let clock_drift = f64::from_bits(shared.clock_drift_bits.load(Ordering::Relaxed));
        let rtt = shared.clock_rtt_us.load(Ordering::Relaxed);
        let snap = Snapshot {
            elapsed_s: started.elapsed().as_secs_f64(),
            connected,
            capture_to_send: stats.capture_to_send.take(),
            network: stats.network.take(),
            jitter_wait: stats.jitter_wait.take(),
            output: stats.output.take(),
            total: stats.total.take(),
            received: now.received - prev.received,
            lost: now.lost - prev.lost,
            late: now.late - prev.late,
            duplicate: now.duplicate - prev.duplicate,
            silence_frames: now.silence_frames - prev.silence_frames,
            frames_shed: now.frames_shed - prev.frames_shed,
            frames_skipped_quiet: now.frames_skipped_quiet - prev.frames_skipped_quiet,
            resyncs: now.resyncs - prev.resyncs,
            samples_dropped: now.samples_dropped - prev.samples_dropped,
            samples_duplicated: now.samples_duplicated - prev.samples_duplicated,
            ignored: now.ignored - prev.ignored,
            ring_full: now.ring_full - prev.ring_full,
            depth_frames: depth,
            drift_clock_ppm: (!clock_drift.is_nan()).then_some(clock_drift),
            drift_audio_ppm: est.audio_drift.ppm(),
            drift_buffer_ppm: est.buffer_drift.ppm(),
            clock_rtt_us: (rtt >= 0).then_some(rtt),
            quic_rtt_us: Some(shared.quic_rtt_us.load(Ordering::Relaxed)).filter(|v| *v >= 0),
            target_frames: stats.target_frames.load(Ordering::Relaxed),
            voice: voice.then(|| voice_snapshot(&stats.voice, &mut prev_voice)),
        };
        prev = now;
        observer.second(&snap);
        if let Some(csv) = csv.as_mut() {
            if !shared.quiet.load(Ordering::Relaxed) {
                println!("{}", report::line(&snap));
            }
            writeln!(csv, "{}", report::csv_row(&snap))?;
            csv.flush()?;
            rows.push(snap);
        }

        if voice {
            let v = &stats.voice;
            let speech = connected.then(|| {
                (
                    load_f32(&v.speech_rms_dbfs_1s),
                    load_f32(&v.speech_clip_ratio_1s),
                )
            });
            for id in checks.second(speech, v.profile()) {
                if console {
                    println!("Voice check: {id}");
                }
            }
            // One line per automatic switch (Task 14 watches them), printed here on the stats
            // thread, never by the voice thread.
            let total = v.auto_switches.load(Ordering::Acquire);
            if total != switches_seen {
                let (log, total) = v.auto_switch_log();
                let new = new_auto_switches(&log, total, switches_seen);
                if console {
                    for s in &report::auto_timeline(new, total, start_us).switches {
                        println!("{}", report::auto_switch_line(s));
                    }
                }
                switches_seen = total;
            }
        }

        let errs = health.errors();
        if errs != reported_errors {
            warn!(
                "the audio stream reported {} error(s)",
                errs - reported_errors
            );
            reported_errors = errs;
        }
        if !realtime_reported && health.realtime_denied() {
            realtime_reported = true;
            warn!("Windows refused real-time priority for the audio thread; expect more dropouts");
        }
    }
    Ok((rows, checks.seen().to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcphonic_proto::wire::{AudioHeader, encode_audio};

    #[test]
    fn phone_sensors_keep_the_latest_proximity_and_posture() {
        let shared = NetShared::new();
        assert_eq!(shared.phone_sensors(), (None, None));
        let ev = |kind, value| MicEvent {
            event_seq: 0,
            capture_time_us: 0,
            kind,
            value,
        };
        shared.note_phone_event(&ev(event_kind::PROXIMITY, 1));
        assert_eq!(shared.phone_sensors(), (Some(true), None));
        shared.note_phone_event(&ev(event_kind::POSTURE, i16::from(posture::HANDHELD)));
        assert_eq!(
            shared.phone_sensors(),
            (Some(true), Some(Posture::Handheld))
        );
        shared.note_phone_event(&ev(event_kind::PROXIMITY, 0));
        shared.note_phone_event(&ev(event_kind::POSTURE, i16::from(posture::MOVING)));
        assert_eq!(shared.phone_sensors(), (Some(false), Some(Posture::Moving)));
        // Unknown kinds and values (a newer phone), and handling spans, change nothing.
        for (kind, value) in [
            (event_kind::POSTURE, 9),
            (event_kind::PROXIMITY, 2),
            (event_kind::HANDLING, 1),
            (77, 1),
        ] {
            shared.note_phone_event(&ev(kind, value));
        }
        assert_eq!(shared.phone_sensors(), (Some(false), Some(Posture::Moving)));
        shared.note_phone_event(&ev(event_kind::POSTURE, i16::from(posture::LYING_STILL)));
        assert_eq!(shared.phone_sensors().1, Some(Posture::LyingStill));
    }

    fn renderer(channels: usize, max_frames: usize) -> (NetSide, Renderer) {
        let (net, audio, _stats) = receiver(ReceiverConfig {
            frame_len: FRAME_LEN,
            target_frames: 1,
            capacity_frames: 16,
            correction_interval: CORRECTION_INTERVAL,
        });
        (
            net,
            Renderer::new(audio, channels, SAMPLE_RATE, max_frames, Arc::default()),
        )
    }

    fn feed(net: &mut NetSide, seq: u32, value: i16) {
        let h = AudioHeader {
            seq,
            capture_time_us: 0,
            send_time_us: 0,
            sample_rate: SAMPLE_RATE,
            samples: FRAME_LEN as u16,
        };
        let mut out = [0u8; MAX_DATAGRAM];
        let n = encode_audio(&h, &[value; FRAME_LEN], &mut out).unwrap();
        assert_eq!(net.on_datagram(&out[..n], 0), NetEvent::Audio);
    }

    #[test]
    fn render_duplicates_mono_into_every_channel_as_f32() {
        let (mut net, mut r) = renderer(2, 4096);
        for seq in 0..4 {
            feed(&mut net, seq, i16::MAX);
        }
        let mut out = vec![0.0f32; 480 * 2];
        r.render(&mut out, 1_000_000, 10_000);
        let played = out
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|f| f[0] > 0.99)
            .count();
        assert!(played > 0, "audio reached the output");
        assert!(out.as_chunks::<2>().0.iter().all(|f| f[0] == f[1]));
    }

    #[test]
    fn callback_larger_than_scratch_is_processed_in_chunks() {
        let (mut net, mut r) = renderer(2, 100);
        for seq in 0..8 {
            feed(&mut net, seq, 1_000);
        }
        // 1 500 frames with a 100-frame scratch buffer: 15 chunks, every sample written.
        let mut out = vec![0i16; 1_500 * 2];
        r.render(&mut out, 1_000_000, 10_000);
        let played = out.iter().filter(|&&s| s == 1_000).count();
        assert!(played >= 480 * 2, "played {played}");
        assert!(out.as_chunks::<2>().0.iter().all(|f| f[0] == f[1]));
    }

    /// A full-scale 440 Hz sine at 48 kHz.
    fn sine(n: usize) -> Vec<i16> {
        (0..n)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                (f32::sin(2.0 * std::f32::consts::PI * 440.0 * t) * 32_767.0) as i16
            })
            .collect()
    }

    fn max_step(x: &[i16]) -> i32 {
        x.windows(2)
            .map(|w| (i32::from(w[1]) - i32::from(w[0])).abs())
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn mute_reaches_zero_in_10_ms() {
        let mut g = MuteGain::new(48_000);
        let target = g.target();
        let input = sine(2_000);
        let mut out = input.clone();
        // Unmuted: untouched.
        g.apply(&mut out[..500]);
        assert_eq!(out[..500], input[..500]);
        target.store(true, Ordering::Relaxed);
        let mut ramp = input[500..].to_vec();
        g.apply(&mut ramp);
        for (k, (&o, &i)) in ramp.iter().zip(&input[500..]).enumerate() {
            if k >= 480 {
                assert_eq!(o, 0, "sample {k} after the mute call");
            } else if i32::from(i).abs() * (480 - k as i32) >= 480 {
                // The scaled value is at least 1: it must not have been cut to zero early.
                assert_ne!(o, 0, "sample {k} of the fade");
            }
        }
    }

    #[test]
    fn mute_fade_has_no_step_larger_than_signal() {
        let mut g = MuteGain::new(48_000);
        let target = g.target();
        let input = sine(1_000);
        let mut out = input.clone();
        target.store(true, Ordering::Relaxed);
        g.apply(&mut out);
        assert!(
            max_step(&out[..=480]) <= max_step(&input[..=480]) + 1,
            "fade {} vs signal {}",
            max_step(&out[..=480]),
            max_step(&input[..=480])
        );
    }

    #[test]
    fn unmute_ramps_up_the_same_way() {
        let mut g = MuteGain::new(48_000);
        let target = g.target();
        target.store(true, Ordering::Relaxed);
        g.apply(&mut sine(1_000));
        target.store(false, Ordering::Relaxed);
        let input = sine(1_000);
        let mut out = input.clone();
        g.apply(&mut out);
        for (k, (&o, &i)) in out.iter().zip(&input).enumerate() {
            if k == 0 {
                assert_eq!(o, 0, "starts from silence");
            } else if k >= 480 {
                assert_eq!(o, i, "sample {k} is back to full");
            } else if i32::from(i).abs() * k as i32 >= 480 {
                assert_ne!(o, 0, "sample {k} of the fade");
            }
        }
        assert!(max_step(&out[..=480]) <= max_step(&input[..=480]) + 1);
    }

    #[test]
    fn mute_flip_mid_fade_reverses_from_where_it_is() {
        let mut g = MuteGain::new(48_000);
        let target = g.target();
        let ones = [1_000i16; 960];
        target.store(true, Ordering::Relaxed);
        let mut a = ones;
        g.apply(&mut a[..240]);
        target.store(false, Ordering::Relaxed);
        g.apply(&mut a[240..]);
        // Halfway down, then straight back up: no jump above one step of the ramp.
        assert!(a.windows(2).all(|w| (w[1] - w[0]).abs() <= 3), "{a:?}");
        assert_eq!(a[959], 1_000);
    }

    /// The renderer applies it after the ring read, and the meter sees the faded output.
    #[test]
    fn muted_renderer_outputs_exact_zeros() {
        let (mut net, mut r) = renderer(1, 4096);
        for seq in 0..16 {
            feed(&mut net, seq, 10_000);
        }
        let mute = r.mute_target();
        let mut out = vec![0.0f32; 480];
        r.render(&mut out, 1_000_000, 0);
        assert!(out.iter().any(|&x| x > 0.1), "audio plays unmuted");
        mute.store(true, Ordering::Relaxed);
        r.render(&mut out, 1_010_000, 0);
        r.render(&mut out, 1_020_000, 0);
        assert!(out.iter().all(|&x| x == 0.0), "exact zeros once faded");
        mute.store(false, Ordering::Relaxed);
        r.render(&mut out, 1_030_000, 0);
        r.render(&mut out, 1_040_000, 0);
        assert!(out.iter().all(|&x| x > 0.1), "back at full level");
    }

    #[test]
    fn out_level_is_the_peak_between_reads() {
        let (mut net, audio, _stats) = receiver(ReceiverConfig {
            frame_len: FRAME_LEN,
            target_frames: 1,
            capacity_frames: 16,
            correction_interval: CORRECTION_INTERVAL,
        });
        let health = Arc::new(StreamHealth::default());
        let mut r = Renderer::new(audio, 1, SAMPLE_RATE, 4096, Arc::clone(&health));
        feed(&mut net, 0, 16_384);
        feed(&mut net, 1, 4_096);
        let mut out = vec![0.0f32; 480];
        r.render(&mut out, 1_000_000, 0);
        r.render(&mut out, 1_010_000, 0);
        let peak = health.take_out_level();
        assert!((peak - 0.5).abs() < 0.01, "the loud callback wins: {peak}");
        assert_eq!(health.take_out_level(), 0.0, "reading starts over");
    }

    #[test]
    fn stop_needs_the_current_peer_and_session() {
        let phone: SocketAddr = "192.0.2.10:40000".parse().unwrap();
        let other: SocketAddr = "192.0.2.11:40000".parse().unwrap();
        assert!(accepts_stop(Some(phone), Some(7), phone, 7));
        assert!(
            !accepts_stop(Some(phone), Some(7), other, 7),
            "other address"
        );
        assert!(
            !accepts_stop(Some(phone), Some(7), phone, 8),
            "other session"
        );
        assert!(!accepts_stop(None, Some(7), phone, 7), "no phone playing");
        assert!(
            !accepts_stop(Some(phone), None, phone, 7),
            "session unknown"
        );
    }

    #[test]
    fn session_end_resets_the_stats_loop_estimators() {
        let (mut net, _audio, stats) = receiver(ReceiverConfig {
            frame_len: FRAME_LEN,
            target_frames: 1,
            capacity_frames: 16,
            correction_interval: CORRECTION_INTERVAL,
        });
        let shared = NetShared::new();
        shared.connected.store(true, Ordering::Relaxed);
        let mut est = Estimators::new(&shared, Counters::read(&stats));
        for k in 0..DRIFT_MIN_POINTS as u64 + 5 {
            est.audio_drift.push(k * 1_000_000, (k * 100) as i64);
            est.buffer_drift.push(k * 1_000_000, (k * 100) as i64);
        }
        stats.received.store(500, Ordering::Relaxed);
        assert!(!est.sync(&shared, Counters::read(&stats)), "same session");
        assert!(est.audio_drift.ppm().is_some());

        end_phone_session(&mut net, &shared);
        assert!(!shared.connected.load(Ordering::Relaxed));
        assert!(est.sync(&shared, Counters::read(&stats)), "session ended");
        assert_eq!(est.audio_drift.ppm(), None, "drift does not span the gap");
        assert_eq!(est.buffer_drift.ppm(), None);
        assert_eq!(est.base.received, 500, "base moves to now");
    }

    #[test]
    fn audio_drift_comes_from_frames_produced_not_received_or_lost() {
        let (_net, _audio, stats) = receiver(ReceiverConfig {
            frame_len: FRAME_LEN,
            target_frames: 1,
            capacity_frames: 16,
            correction_interval: CORRECTION_INTERVAL,
        });
        let shared = NetShared::new();
        let mut est = Estimators::new(&shared, Counters::read(&stats));
        // The phone runs 300 ppm fast: 100.03 frames per PC second. Every other second a
        // wifi stall makes the PC count losses, late frames and underruns, none of which
        // changes how much audio the phone produced.
        let t0 = 5_000_000u64;
        for s in 0..120u64 {
            let now_us = t0 + s * 1_000_000;
            let produced = (s as f64 * 100.0 * (1.0 + 300e-6)) as u64 + 1;
            if s % 2 == 1 {
                stats.lost.fetch_add(45, Ordering::Relaxed);
                stats.late.fetch_add(65, Ordering::Relaxed);
            }
            est.push_audio(now_us, produced);
        }
        let ppm = est.audio_drift.ppm().unwrap();
        assert!((ppm - 300.0).abs() < 10.0, "{ppm}");

        // The stream restarts (its frame count falls back): the estimate starts over.
        est.push_audio(t0 + 200_000_000, 1);
        assert_eq!(est.audio_drift.ppm(), None);
    }

    #[test]
    fn drift_needs_enough_points() {
        let mut d = Drift::new();
        for k in 0..DRIFT_MIN_POINTS as u64 - 1 {
            d.push(k * 1_000_000, (k * 100) as i64);
        }
        assert_eq!(d.ppm(), None);
        d.push(9_000_000, 900);
        let ppm = d.ppm().unwrap();
        assert!((ppm - 100.0).abs() < 1e-6, "{ppm}");
    }

    #[test]
    fn voice_snapshot_reads_gauges_and_interval_counters() {
        use pcphonic_engine::store_f32;
        let v = VoiceStats::default();
        let mut prev = VoiceCounters::read(&v);
        v.raise_in_peak(0.5);
        store_f32(&v.gain_db, 12.5);
        store_f32(&v.vad, 0.75);
        v.concealed.fetch_add(3, Ordering::Relaxed);
        v.late.fetch_add(2, Ordering::Relaxed);
        v.process.record(120);
        v.wake.record(300);
        v.delay_us.store(11_000, Ordering::Relaxed);
        // The stage has not published a profile yet: the CSV cell will be empty.
        assert_eq!(v.profile(), None);
        v.set_profile(pcphonic_dsp::voice::ProfileId::Table);
        let s = voice_snapshot(&v, &mut prev);
        assert!(
            (s.in_peak_dbfs - lin_to_db(0.5)).abs() < 1e-6,
            "{}",
            s.in_peak_dbfs
        );
        assert_eq!((s.gain_db, s.vad), (12.5, 0.75));
        assert_eq!((s.concealed, s.late), (3, 2));
        assert!(s.proc_max_us >= 120 && s.wake_p99_us > 0, "{s:?}");
        assert_eq!(s.delay_us, 11_000);
        assert_eq!(s.profile, Some(pcphonic_dsp::voice::ProfileId::Table));
        // The next interval: counters are deltas, the peak and timings start over, the delay
        // and gauges stay.
        v.concealed.fetch_add(1, Ordering::Relaxed);
        let s = voice_snapshot(&v, &mut prev);
        assert_eq!((s.concealed, s.late), (1, 0));
        assert_eq!(s.in_peak_dbfs, -120.0);
        assert_eq!((s.proc_max_us, s.wake_p99_us), (0, 0));
        assert_eq!((s.gain_db, s.delay_us), (12.5, 11_000));
    }

    #[test]
    fn voice_snapshot_reads_events_and_non_finite() {
        let v = VoiceStats::default();
        let mut prev = VoiceCounters::read(&v);
        v.events.fetch_add(4, Ordering::Relaxed);
        v.non_finite.fetch_add(2, Ordering::Relaxed);
        let s = voice_snapshot(&v, &mut prev);
        assert_eq!((s.events, s.non_finite), (4, 2));
        v.events.fetch_add(1, Ordering::Relaxed);
        let s = voice_snapshot(&v, &mut prev);
        assert_eq!((s.events, s.non_finite), (1, 0), "per interval");
    }

    /// Final review I2: the stats loop prints each switch once, the newest ones since the last
    /// look, also past the log's end.
    #[test]
    fn new_auto_switches_are_the_tail_since_the_last_look() {
        use pcphonic_dsp::voice::{AutoReason, ProfileId};
        use pcphonic_engine::AutoSwitch;
        let sw = |at_ms| AutoSwitch {
            at_ms,
            from: ProfileId::Hand,
            to: ProfileId::Table,
            reason: AutoReason::LyingStill,
        };
        let log = [sw(1), sw(2), sw(3)];
        assert!(new_auto_switches(&log, 3, 3).is_empty());
        assert_eq!(new_auto_switches(&log, 3, 1), &log[1..]);
        assert_eq!(new_auto_switches(&log, 3, 0), &log[..]);
        // More new switches than the log keeps: all the log.
        assert_eq!(new_auto_switches(&log, 40, 2), &log[..]);
        // A count that went back (never: one writer) prints nothing.
        assert!(new_auto_switches(&log, 3, 5).is_empty());
    }

    #[test]
    fn engine_has_the_voice_stage_only_when_asked() {
        use crate::cli::{Cli, Command, voice_config};
        use clap::Parser as _;
        let Command::Run(args) = Cli::try_parse_from(["pcphonic-desktop", "run"])
            .unwrap()
            .command
        else {
            panic!("run expected")
        };
        let e = engine(&args, voice_config(&args)).unwrap();
        assert!(e.voice.is_some());
        assert_eq!(e.stats.voice.delay_us.load(Ordering::Relaxed), 11_000);
        let e = engine(&args, None).unwrap();
        assert!(e.voice.is_none());
        assert_eq!(e.stats.voice.delay_us.load(Ordering::Relaxed), 0);
    }

    /// `--voice auto` (the default) turns the stage's automatic profile on; a named profile
    /// keeps it off.
    #[test]
    fn engine_turns_the_automatic_profile_on_only_for_auto() {
        use crate::cli::{Cli, Command, voice_config};
        use clap::Parser as _;
        for (argv, auto) in [
            (&["pcphonic-desktop", "run"][..], true),
            (&["pcphonic-desktop", "run", "--voice", "auto"][..], true),
            (&["pcphonic-desktop", "run", "--voice", "table"][..], false),
        ] {
            let Command::Run(args) = Cli::try_parse_from(argv).unwrap().command else {
                panic!("run expected")
            };
            let e = engine(&args, voice_config(&args)).unwrap();
            assert_eq!(e.voice.unwrap().stage.is_auto(), auto, "{argv:?}");
        }
    }

    #[test]
    fn streak_ignores_seconds_without_speech() {
        assert_eq!(next_streak(0, Some(true)), 1);
        assert_eq!(next_streak(3, Some(true)), 4);
        assert_eq!(next_streak(3, None), 3);
        assert_eq!(next_streak(0, None), 0);
        assert_eq!(next_streak(3, Some(false)), 0);
        // Pauses between words do not break a run of quiet speech.
        let seconds = [Some(true), None, None, Some(true), None, Some(true)];
        assert_eq!(seconds.into_iter().fold(0, next_streak), 3);
        assert_eq!(next_streak(u32::MAX, Some(true)), u32::MAX);
    }

    fn checks_over(seconds: &[Option<(f32, f32)>]) -> Vec<Vec<&'static str>> {
        checks_in(seconds, Some(pcphonic_dsp::voice::ProfileId::Hand))
    }

    fn checks_in(
        seconds: &[Option<(f32, f32)>],
        profile: Option<pcphonic_dsp::voice::ProfileId>,
    ) -> Vec<Vec<&'static str>> {
        let mut c = VoiceChecks::default();
        seconds.iter().map(|s| c.second(*s, profile)).collect()
    }

    #[test]
    fn voice_checks_raise_each_problem_once_per_streak() {
        let quiet = Some((-50.0, 0.0));
        let fine = Some((-20.0, 0.0));
        let pause = Some((f32::NAN, f32::NAN));
        let mut seconds = vec![quiet; 9];
        seconds.push(pause);
        seconds.push(quiet); // the 10th quiet second
        seconds.extend([quiet, quiet]); // still the same streak: said once
        seconds.push(fine); // the streak ends
        seconds.extend(vec![quiet; 10]); // a new streak: said again
        let raised = checks_over(&seconds);
        let at: Vec<(usize, &str)> = raised
            .iter()
            .enumerate()
            .flat_map(|(i, ids)| ids.iter().map(move |id| (i, *id)))
            .collect();
        assert_eq!(at, vec![(10, "voice_quiet"), (23, "voice_quiet")]);
    }

    #[test]
    fn voice_checks_clipping_after_5_s_and_reset_without_a_stream() {
        let clipped = Some((-10.0, 0.01));
        let mut seconds = vec![clipped; 4];
        seconds.push(None); // the phone went away: the streak starts over
        seconds.extend(vec![clipped; 5]);
        let raised = checks_over(&seconds);
        assert!(raised[..9].iter().all(Vec::is_empty), "{raised:?}");
        assert_eq!(raised[9], vec!["voice_clipping"]);
        // Exactly at the thresholds is fine: −45 dBFS is not quiet, 0.1 % is not clipping.
        let edge = checks_over(&[Some((-45.0, 0.001)); 12]);
        assert!(edge.iter().all(Vec::is_empty), "{edge:?}");
    }

    /// Final review I1: a phone lying on the table with quiet speech goes to Far, which is the
    /// answer to quiet speech; the quiet check must not then ask the user to move the phone.
    /// The same quiet speech in Hand still raises it. One second is 100 frames.
    #[test]
    fn voice_quiet_is_not_raised_in_far_but_is_in_hand() {
        use pcphonic_dsp::voice::{AutoProfile, Posture, ProfileId, SensorState};
        let quiet = QUIET_SPEECH_DBFS - 3.0;
        let on_table = SensorState {
            posture: Some(Posture::LyingStill),
            ..SensorState::default()
        };
        let mut auto = AutoProfile::new();
        let mut checks = VoiceChecks::default();
        let mut now = 0;
        let mut raised = Vec::new();
        for _ in 0..30 {
            for _ in 0..100 {
                auto.update(&on_table, 0.0, quiet, now);
                now += 1;
            }
            raised.extend(checks.second(Some((quiet, 0.0)), Some(auto.current())));
        }
        assert_eq!(auto.current(), ProfileId::Far);
        assert!(raised.is_empty(), "{raised:?}");
        // The user chose Far: the same.
        let far = vec![Some((quiet, 0.0)); 30];
        assert!(
            checks_in(&far, Some(ProfileId::Far))
                .iter()
                .all(Vec::is_empty)
        );
        // In Hand (or before the stage set a profile), the same speech raises it at 10 s.
        for profile in [Some(ProfileId::Hand), None] {
            let raised = checks_in(&far, profile);
            assert_eq!(raised[9], vec!["voice_quiet"], "{profile:?}");
        }
    }

    #[test]
    fn voice_checks_remember_every_problem_seen() {
        let mut c = VoiceChecks::default();
        for _ in 0..10 {
            c.second(Some((-50.0, 0.01)), None);
        }
        // In the order they were first raised: clipping after 5 s, quiet after 10 s.
        assert_eq!(c.seen(), ["voice_clipping", "voice_quiet"]);
    }
}
