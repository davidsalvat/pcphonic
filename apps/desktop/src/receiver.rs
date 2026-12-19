//! The receiver as a library (desktop app spec §6): [`start`] runs the whole receiver
//! in-process (engine, output, voice thread, QUIC server, discovery, control and stats threads)
//! and returns a [`ReceiverHandle`]; the console tool and the desktop app are its clients.
//!
//! The pairing code and the hints go to a [`PairingView`]. Everything the console printed
//! besides them (per-second lines, events, the session CSV and JSON) happens only with
//! [`ReceiverConfig::console`].
//!
//! The window's [`UiSnapshot`] is written by the stats thread (about 50 times a second, from the
//! same counters and voice stats its one-second rows read) into a mutex the handle copies from;
//! no audio or voice thread ever touches it.

use std::io::IsTerminal as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use pcphonic_dsp::voice::auto::CLOSE_VOICE_EXIT_DBFS;
use pcphonic_dsp::voice::{Posture, ProfileId, VoiceCommand, lin_to_db};
use pcphonic_engine::{Stats, load_f32};
use pcphonic_proto::{Majors, PcId, QUIC_PORT, SUPPORTED_MAJORS};
use pcphonic_transport::{MIC_RESERVE_TIMEOUT, Server, ServerOptions, TrustState, WindowTiming};
use serde::Serialize;
use tracing::warn;

use crate::cli::{self, RunArgs};
use crate::health::StreamHealth;
use crate::instance::InstanceLock;
use crate::net::{
    Control, ControlMsg, ControlSetup, EngineSink, PngGuard, congestion, pc_name, start_responder,
};
use crate::paths::DataDir;
use crate::phones::{self, Forget};
use crate::pose::{PhoneShapeInfo, PoseReading, PoseState};
use crate::report::Snapshot;
use crate::route::{bars, decode_route};
use crate::run::{
    self, Engine, NetShared, Output, Recording, SILENT_PHONE_US, StatsInputs, StatsObserver,
};
use crate::view::{Hint, PairingView};
use crate::voice::{self, Commands, VoiceThread};
use crate::{identity_store, qr};

/// Loss over the last second from which the connection is unstable, %.
const UNSTABLE_LOSS_PCT: f32 = 5.0;
/// The meter's range: this level and below shows empty, 0 dBFS full.
const METER_FLOOR_DB: f32 = -60.0;
/// The meter falls back with this time constant (it rises at once): calm, spec §12.
const METER_RELEASE_S: f32 = 0.3;
/// Voice activity above this is speech.
const SPEAKING_VAD: f32 = 0.5;
/// Speech (or its absence) must last this long before `speaking` changes.
const SPEAKING_HOLD_US: u64 = 200_000;

/// Where the audio goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputChoice {
    /// "CABLE Input" (VB-CABLE must be installed; checked first, exit code 2 if not).
    Cable,
    /// Nowhere: a timer pulls the audio at 48 kHz like a device and throws it away. No audio
    /// device is opened (tests, CI).
    Null,
}

/// How to run the receiver.
#[derive(Debug, Clone)]
pub struct ReceiverConfig {
    /// The identity, the trusted phones and the instance lock.
    pub data_dir: DataDir,
    /// The `run` flags (the desktop app uses [`RunArgs::default`]).
    pub run: RunArgs,
    /// Open a pairing window at once (`pair`). Without trusted phones one opens anyway.
    pub pairing: bool,
    pub output: OutputChoice,
    /// The developer console: per-second lines, event lines, the `c` key, and the session's
    /// CSV and JSON under `run.out_dir`. The desktop app leaves it off (nothing printed or
    /// written).
    pub console: bool,
}

/// How the phone's connection looks, for the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Connection {
    /// No phone session.
    Searching,
    /// A phone streams and its audio arrives.
    Connected,
    /// A phone is connected but loses audio (5 % or more over the last second) or went silent.
    Unstable,
    /// The output stopped: nothing plays any more.
    Problem,
}

/// Where the phone is, as the window draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Position {
    Ear,
    Hand,
    Table,
    Pocket,
    Far,
}

/// The position the user asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionChoice {
    /// From the phone's sensors.
    Auto,
    Fixed(Position),
}

/// How the phone reaches the PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    Wifi,
    Cable,
}

/// The numbers shown only with "Mostrar números". `None`: not known yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Numbers {
    /// Median phone-to-VB-CABLE delay over the last second, ms.
    pub delay_ms: Option<f32>,
    /// Audio lost over the last second, %.
    pub loss_pct: f32,
    /// Network delay spread over the last second (p95 − p50), ms.
    pub jitter_ms: Option<f32>,
    /// The phone's audio clock against the PC's, ppm.
    pub drift_ppm: Option<f32>,
}

/// What the window shows, a plain copy (serde, camelCase).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSnapshot {
    pub connection: Connection,
    pub muted: bool,
    /// `None`: no phone, or no voice processing.
    pub position: Option<Position>,
    /// The position was chosen by the user (not from the sensors).
    pub chosen_by_user: bool,
    /// What goes to VB-CABLE, smoothed: 0 (−60 dBFS or less) to 1 (0 dBFS).
    pub voice_level: f32,
    pub speaking: bool,
    pub route: Option<Route>,
    /// Connection quality, 0 to 4.
    pub bars: u8,
    pub numbers: Numbers,
}

impl Default for UiSnapshot {
    fn default() -> Self {
        Self {
            connection: Connection::Searching,
            muted: false,
            position: None,
            chosen_by_user: false,
            voice_level: 0.0,
            speaking: false,
            route: None,
            bars: 0,
            numbers: Numbers::default(),
        }
    }
}

/// A stored phone, to forget it: hex of its fingerprint. Never shown or logged.
#[derive(Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct PhoneKey(String);

impl std::fmt::Debug for PhoneKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PhoneKey(..)")
    }
}

/// A trusted phone, for the settings page.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneEntry {
    pub key: PhoneKey,
    /// The phone's stored name (personal data: never logged).
    pub label: String,
}

impl std::fmt::Debug for PhoneEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PhoneEntry(..)")
    }
}

/// The window's position for the voice profile in use. `pocket`: the phone is in a pocket (it
/// then uses the Hand profile, but the window draws the pocket).
pub fn position_of(profile: ProfileId, pocket: bool) -> Position {
    if pocket {
        return Position::Pocket;
    }
    match profile {
        ProfileId::Ear => Position::Ear,
        ProfileId::Hand => Position::Hand,
        ProfileId::Table => Position::Table,
        ProfileId::Far => Position::Far,
    }
}

/// The phone is in a pocket: near, held and the voice muffled or quiet (below
/// [`CLOSE_VOICE_EXIT_DBFS`] on the speech-level meter). The same condition the automatic voice
/// profile uses to refuse Ear (`pcphonic_dsp::voice::auto`, Task 14 device run D1): there it
/// gives Hand, here the window draws the pocket.
pub fn pocket_situation(near: bool, posture: Posture, muffled: bool) -> bool {
    near && posture == Posture::Handheld && muffled
}

/// Follows [`pocket_situation`] from the phone's latest sensor state and the speech level, the
/// way the automatic profile does: the voice is judged only on speech (a pause keeps the last
/// judgment) and only near and held; a Moving moment (walking with the phone in a pocket) keeps
/// the answer; anything else forgets the voice.
#[derive(Debug, Default)]
struct PocketWatch {
    /// The last speech heard near and held was muffled (`None`: none heard).
    muffled: Option<bool>,
    pocket: bool,
}

impl PocketWatch {
    /// `speech_dbfs`: the speech-level meter (NaN when there was no speech).
    fn update(&mut self, near: Option<bool>, posture: Option<Posture>, speech_dbfs: f32) -> bool {
        match (near, posture) {
            (Some(true), Some(Posture::Handheld)) => {
                if speech_dbfs.is_finite() {
                    self.muffled = Some(speech_dbfs < CLOSE_VOICE_EXIT_DBFS);
                }
                self.pocket = pocket_situation(true, Posture::Handheld, self.muffled == Some(true));
            }
            // Walking with the phone in a pocket (or at the ear): no change.
            (Some(true), Some(Posture::Moving)) => {}
            _ => {
                self.muffled = None;
                self.pocket = false;
            }
        }
        self.pocket
    }
}

/// The voice profile for a position the user chose (a pocket is processed as Hand).
fn profile_for(p: Position) -> ProfileId {
    match p {
        Position::Ear => ProfileId::Ear,
        Position::Hand | Position::Pocket => ProfileId::Hand,
        Position::Table => ProfileId::Table,
        Position::Far => ProfileId::Far,
    }
}

/// The connection state: `fatal` the output stopped, `session` a phone session is on,
/// `audio_age_us` since its last audio, `loss_pct` over the last second.
fn connection_of(fatal: bool, session: bool, audio_age_us: u64, loss_pct: f32) -> Connection {
    if fatal {
        Connection::Problem
    } else if !session {
        Connection::Searching
    } else if audio_age_us >= SILENT_PHONE_US || loss_pct >= UNSTABLE_LOSS_PCT {
        Connection::Unstable
    } else {
        Connection::Connected
    }
}

/// A level in dBFS on the meter's 0..1 scale.
fn meter_01(db: f32) -> f32 {
    ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)
}

/// The meter's ballistics: rises at once, falls back with [`METER_RELEASE_S`].
#[derive(Debug, Clone, Copy)]
struct Meter {
    db: f32,
}

impl Meter {
    fn new() -> Self {
        Self { db: -100.0 }
    }

    fn update(&mut self, db: f32, dt_s: f32) -> f32 {
        if db >= self.db {
            self.db = db;
        } else {
            let a = 1.0 - (-dt_s.max(0.0) / METER_RELEASE_S).exp();
            self.db += (db - self.db) * a;
        }
        self.db
    }
}

/// Speaking: voice activity above [`SPEAKING_VAD`] for the last 200 ms turns it on; below it
/// for 200 ms turns it off (no flicker between words).
#[derive(Debug, Clone, Copy, Default)]
struct Speaking {
    on: bool,
    /// Since when the voice activity has disagreed with `on`, us.
    since_us: Option<u64>,
}

impl Speaking {
    fn update(&mut self, vad: f32, now_us: u64) -> bool {
        let above = vad > SPEAKING_VAD;
        if above == self.on {
            self.since_us = None;
        } else {
            let since = *self.since_us.get_or_insert(now_us);
            if now_us.saturating_sub(since) >= SPEAKING_HOLD_US {
                self.on = above;
                self.since_us = None;
            }
        }
        self.on
    }
}

/// The window's state shared by the stats thread (writes) and the handle (reads).
struct UiState {
    snap: Mutex<UiSnapshot>,
    /// The mute target the output's renderer follows (shared with it).
    muted: Arc<AtomicBool>,
    chosen_by_user: AtomicBool,
    /// Times the stats thread wrote `snap`.
    snapshot_updates: AtomicU64,
}

/// Turns the stats loop's ticks and rows into the [`UiSnapshot`].
struct UiObserver {
    ui: Arc<UiState>,
    meter: Meter,
    speaking: Speaking,
    numbers: Numbers,
    last_tick_us: Option<u64>,
    pocket: PocketWatch,
}

impl UiObserver {
    fn new(ui: Arc<UiState>) -> Self {
        Self {
            ui,
            meter: Meter::new(),
            speaking: Speaking::default(),
            numbers: Numbers::default(),
            last_tick_us: None,
            pocket: PocketWatch::default(),
        }
    }
}

impl StatsObserver for UiObserver {
    fn tick(&mut self, stats: &Stats, shared: &NetShared, health: &StreamHealth, now_us: u64) {
        let session = shared.connected.load(Ordering::Relaxed);
        let audio_age = now_us.saturating_sub(shared.last_audio_us.load(Ordering::Relaxed));
        let connection = connection_of(
            health.fatal().is_some(),
            session,
            audio_age,
            self.numbers.loss_pct,
        );
        let live = session && audio_age < SILENT_PHONE_US;
        // The voice stage publishes its fixed delay when it is built; 0 without it.
        let voice = stats.voice.delay_us.load(Ordering::Relaxed) > 0;
        let dt_s = self
            .last_tick_us
            .map_or(0.0, |t| now_us.saturating_sub(t) as f32 / 1e6);
        self.last_tick_us = Some(now_us);
        let db = if live {
            lin_to_db(health.take_out_level())
        } else {
            -100.0
        };
        let level = meter_01(self.meter.update(db, dt_s));
        let speaking = if live && voice {
            self.speaking.update(load_f32(&stats.voice.vad), now_us)
        } else {
            self.speaking = Speaking::default();
            false
        };
        // The pocket: near, held and a muffled voice (the condition the automatic profile uses
        // to refuse Ear), from the phone's sensor events and the voice stage's speech level. Only
        // when the automatic choice is on: a position the user picked is shown as picked.
        let (near, posture) = shared.phone_sensors();
        let pocket = self
            .pocket
            .update(near, posture, load_f32(&stats.voice.speech_rms_dbfs_1s))
            && !self.ui.chosen_by_user.load(Ordering::Relaxed);
        let position = if session && voice {
            stats.voice.profile().map(|p| position_of(p, pocket))
        } else {
            None
        };
        let route = decode_route(shared.route.load(Ordering::Relaxed)).filter(|_| session);
        // QUIC's round trip on the Mic owner's connection (-1: not known yet).
        let rtt_ms = shared.quic_rtt_us.load(Ordering::Relaxed).max(0) as f32 / 1_000.0;
        let bars = match connection {
            Connection::Searching | Connection::Problem => 0,
            Connection::Unstable => 1,
            Connection::Connected => bars(self.numbers.loss_pct, rtt_ms),
        };
        let next = UiSnapshot {
            connection,
            muted: false,
            position,
            chosen_by_user: false,
            voice_level: level,
            speaking,
            route,
            bars,
            numbers: self.numbers,
        };
        match self.ui.snap.lock() {
            Ok(mut s) => *s = next,
            Err(poisoned) => *poisoned.into_inner() = next,
        }
        self.ui.snapshot_updates.fetch_add(1, Ordering::Relaxed);
    }

    fn second(&mut self, row: &Snapshot) {
        let sent = row.received + row.lost;
        let ms = |us: u64| us as f32 / 1_000.0;
        self.numbers = Numbers {
            delay_ms: (row.total.count > 0).then(|| ms(row.total.p50_us)),
            loss_pct: if sent == 0 {
                0.0
            } else {
                row.lost as f32 * 100.0 / sent as f32
            },
            jitter_ms: (row.network.count > 0)
                .then(|| ms(row.network.p95_us.saturating_sub(row.network.p50_us))),
            drift_ppm: row.drift_audio_ppm.map(|v| v as f32),
        };
    }
}

/// Counters that only move while the receiver's threads run ([`ReceiverHandle::liveness`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Liveness {
    /// Times the stats thread wrote the window's snapshot (about 50 a second).
    pub snapshot_updates: u64,
    /// Output callbacks so far (VB-CABLE or the null output, 100 a second with `Null`).
    pub output_callbacks: u64,
}

/// How the stats thread ended.
enum StatsEnd {
    /// The console's session record and its rows, for the summary and the JSON.
    Console(Recording, Vec<Snapshot>),
    App,
}

/// Everything the running receiver owns, stopped in order by [`stop_all`].
struct Running {
    args: RunArgs,
    stats: Option<JoinHandle<anyhow::Result<StatsEnd>>>,
    control: JoinHandle<()>,
    voice: Option<VoiceThread>,
    server: Arc<Server>,
    rt: tokio::runtime::Runtime,
    output: Output,
    _png: PngGuard,
    _instance: InstanceLock,
}

/// The running receiver. Dropping it stops it like [`ReceiverHandle::shutdown`] (without the
/// result).
pub struct ReceiverHandle {
    ui: Arc<UiState>,
    /// The voice stage's commands; `None` with `--voice off`.
    commands: Option<Commands>,
    control: mpsc::Sender<ControlMsg>,
    dir: DataDir,
    stop: Arc<AtomicBool>,
    /// The Mic owner's pose, size and Pose support (written by the control thread).
    pose: Arc<PoseState>,
    /// The secure server's UDP port.
    port: u16,
    running: Option<Running>,
}

/// Starts the receiver: checks VB-CABLE (unless `Null`), takes the single-instance lock
/// (another receiver on the same data folder fails with [`crate::ALREADY_RUNNING`]), loads the
/// identity and phones, starts the output, the voice thread, the secure server, discovery and
/// the control and stats threads. A pairing window opens at once with `cfg.pairing` or when no
/// phone is trusted; its code goes to `view`.
pub fn start(cfg: ReceiverConfig, view: Arc<dyn PairingView>) -> anyhow::Result<ReceiverHandle> {
    let ReceiverConfig {
        data_dir: dir,
        run: args,
        pairing,
        output: choice,
        console,
    } = cfg;
    // 1. Devices first: a setup problem exits with code 2 before anything is opened.
    let devs = match choice {
        OutputChoice::Cable => Some(run::check_devices()?),
        OutputChoice::Null => None,
    };
    // 2. One instance, before any socket or stream.
    let instance = InstanceLock::acquire(&dir)?;
    // A code left by a crash is no longer valid; this one goes when we stop, however we stop.
    qr::remove_stale_png(&dir);
    let png = PngGuard(dir.clone());
    let identity = identity_store::load_or_create(&dir)?;
    let trusted = phones::load(&dir)?;
    let pairing = pairing || trusted.phones().is_empty();

    // 3. Engine and output (the server's clock is anchored to it).
    let voice_cfg = cli::voice_config(&args);
    let Engine {
        net,
        audio,
        stats,
        voice: voice_parts,
    } = run::engine(&args, voice_cfg)?;
    let output = match &devs {
        Some(devs) => run::start_output(devs, audio, &args, console)?,
        None => run::open_null(audio)?,
    };
    let shared = Arc::new(NetShared::new());
    let stop = Arc::new(AtomicBool::new(false));

    // 3b. The voice thread, warmed up before any phone can connect, and the compare key.
    // The guard stops and joins the thread on every way out of this function, errors included.
    let (voice_thread, commands) = match voice_parts {
        Some(v) => {
            let handle = VoiceThread::new(
                voice::spawn_voice_thread(v.stage, v.waker, output.clock, Arc::clone(&stop))?,
                Arc::clone(&stop),
            );
            let commands: Commands = Arc::new(Mutex::new(v.commands));
            if console && std::io::stdin().is_terminal() {
                voice::spawn_console_keys(Arc::clone(&commands))?;
                println!("Press c then Enter to switch between the original and the clean voice.");
            }
            (Some(handle), Some(commands))
        }
        None => {
            if console && args.less_delay {
                println!("--less-delay does nothing with --voice off (there is no processing)");
            }
            (None, None)
        }
    };

    // 4. Secure server, discovery and the control thread.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("pcphonic-net")
        .enable_all()
        .build()
        .context("cannot start the network threads")?;
    let majors = Majors::new(SUPPORTED_MAJORS).context("no connection version is supported")?;
    let pc_id = PcId::from_fingerprint(&identity.fingerprint());
    let trust = Arc::new(TrustState::new(trusted.clone()));
    let pc_clock = output.clock;
    let opts = ServerOptions {
        identity,
        trust: Arc::clone(&trust),
        port: QUIC_PORT,
        pc_name: pc_name(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        congestion: congestion(args.cc),
        clock: Arc::new(move || pc_clock.now_us()),
        majors,
        window_timing: WindowTiming::DEFAULT,
        mic_reserve_timeout: MIC_RESERVE_TIMEOUT,
    };
    let sink = EngineSink::new(net, Arc::clone(&shared));
    let (server, events) = {
        let _rt = rt.enter();
        pcphonic_transport::Server::start(opts, Box::new(sink))
            .context("cannot start the secure connection")?
    };
    let port = server.local_port();
    if port != QUIC_PORT {
        warn!("the usual port is busy; using another one (phones learn it by themselves)");
    }
    start_responder(&rt, args.port, pc_id, port, majors);
    let server = Arc::new(server);

    // The session record before any thread that would have to be stopped if it fails.
    let recording = if console {
        Some(Recording::start(
            &args.out_dir,
            voice_cfg,
            args.voice.is_auto(),
        )?)
    } else {
        None
    };

    let pose = Arc::new(PoseState::new());
    let (ctl_tx, ctl_rx) = mpsc::channel();
    {
        let ctl_tx = ctl_tx.clone();
        rt.spawn(async move {
            let mut events = events;
            while let Some(e) = events.recv().await {
                if ctl_tx.send(ControlMsg::Server(e)).is_err() {
                    break;
                }
            }
        });
    }
    let control = {
        let ctl = Control::new(ControlSetup {
            dir: dir.clone(),
            server: Arc::clone(&server),
            trust,
            shared: Arc::clone(&shared),
            view: Arc::clone(&view),
            console,
            pairing,
            trusted,
            pc_id,
            port,
            majors,
            pose: Arc::clone(&pose),
        });
        let stop = Arc::clone(&stop);
        let handle = rt.handle().clone();
        thread::Builder::new()
            .name("pcphonic-control".into())
            .spawn(move || {
                // `open_pairing` starts its rotation task on the runtime.
                let _rt = handle.enter();
                ctl.run(&ctl_rx, &stop);
            })
            .context("cannot start the control thread")?
    };
    if !pairing {
        view.say(Hint::NoPhoneYet);
    }

    let ui = Arc::new(UiState {
        snap: Mutex::new(UiSnapshot::default()),
        muted: Arc::clone(&output.mute),
        chosen_by_user: AtomicBool::new(commands.is_some() && !args.voice.is_auto()),
        snapshot_updates: AtomicU64::new(0),
    });
    let health = Arc::clone(&output.health);
    let clock = output.clock;
    let pose_wanted = args.pose_wanted;
    let mut handle = ReceiverHandle {
        ui: Arc::clone(&ui),
        commands,
        control: ctl_tx,
        dir,
        stop: Arc::clone(&stop),
        pose,
        port,
        running: Some(Running {
            args,
            stats: None,
            control,
            voice: voice_thread,
            server,
            rt,
            output,
            _png: png,
            _instance: instance,
        }),
    };

    // The delay comparison runs (window open vs hidden) ask for the pose with no window.
    if pose_wanted {
        handle.set_pose_wanted(true);
    }

    // 5. The stats loop on its own thread until `stop` (or the output dies). From here on an
    // error drops `handle`, which stops everything started above.
    let stats_thread = thread::Builder::new()
        .name("pcphonic-stats".into())
        .spawn(move || {
            let mut observer = UiObserver::new(ui);
            let ended = match recording {
                Some(mut rec) => rec
                    .record(&stats, &shared, &health, clock, &stop, &mut observer)
                    .map(|rows| StatsEnd::Console(rec, rows)),
                None => run::watch(
                    &StatsInputs {
                        stats: &stats,
                        shared: &shared,
                        health: &health,
                        clock,
                        started: Instant::now(),
                    },
                    &stop,
                    &mut observer,
                )
                .map(|()| StatsEnd::App),
            };
            // Without its stats loop the session is over (a CSV that cannot be written).
            stop.store(true, Ordering::Relaxed);
            ended
        })
        .context("cannot start the stats thread")?;
    if let Some(r) = handle.running.as_mut() {
        r.stats = Some(stats_thread);
    }
    Ok(handle)
}

/// Stops everything `r` owns, in order: stats, control and voice threads, then the server
/// (phones are told the PC is stopping, and keep searching quietly), the network threads and the
/// output. The console's session summary and JSON are written last.
fn stop_all(r: Running, stop: &AtomicBool) -> anyhow::Result<()> {
    let Running {
        args,
        stats,
        control,
        voice,
        server,
        rt,
        output,
        _png,
        _instance,
    } = r;
    stop.store(true, Ordering::Relaxed);
    let ended = match stats.map(JoinHandle::join) {
        Some(Ok(ended)) => Some(ended),
        Some(Err(_)) => {
            warn!("the stats thread panicked");
            None
        }
        None => None,
    };
    if control.join().is_err() {
        warn!("the control thread panicked");
    }
    // Joined here, before the server goes: it sees `stop` within one park (5 ms).
    drop(voice);
    match Arc::try_unwrap(server) {
        Ok(server) => rt.block_on(server.shutdown()),
        Err(_) => warn!("the secure connection could not be closed cleanly"),
    }
    rt.shutdown_timeout(Duration::from_secs(1));
    match ended {
        Some(Ok(StatsEnd::Console(rec, rows))) => rec.finish(
            &args,
            output,
            &rows,
            serde_json::json!({
                "kind": "quic",
                "cc": format!("{:?}", args.cc).to_lowercase(),
            }),
        ),
        Some(Err(e)) => Err(e),
        Some(Ok(StatsEnd::App)) | None => {
            let fatal = output.health.fatal();
            drop(output);
            match fatal {
                Some(kind) => anyhow::bail!("the VB-CABLE output stopped ({kind})"),
                None => Ok(()),
            }
        }
    }
}

/// Runs [`stop_all`] on a short thread of its own and waits for it: the server's `block_on` and
/// the runtime's `shutdown_timeout` panic when called from inside a tokio runtime (a Tauri
/// command, the app's teardown), and a plain thread is never inside one.
fn stop_elsewhere(r: Running, stop: &Arc<AtomicBool>) -> anyhow::Result<()> {
    let stop = Arc::clone(stop);
    thread::Builder::new()
        .name("pcphonic-stop".into())
        .spawn(move || stop_all(r, &stop))
        .context("cannot start the thread that stops the receiver")?
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("stopping the receiver panicked")))
}

impl ReceiverHandle {
    /// What the window shows now.
    pub fn snapshot(&self) -> UiSnapshot {
        let mut s = match self.ui.snap.lock() {
            Ok(s) => s.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        s.muted = self.ui.muted.load(Ordering::Relaxed);
        s.chosen_by_user = self.ui.chosen_by_user.load(Ordering::Relaxed);
        s
    }

    /// Mutes or unmutes what goes to VB-CABLE: the output fades to silence (or back) in 10 ms.
    pub fn set_mute(&self, on: bool) {
        self.ui.muted.store(on, Ordering::Relaxed);
    }

    /// The position (voice profile) from the sensors, or a fixed one. Nothing without voice
    /// processing.
    pub fn set_position(&self, choice: PositionChoice) {
        let ok = match choice {
            PositionChoice::Auto => self.command(VoiceCommand::SetAuto(true)),
            PositionChoice::Fixed(p) => {
                self.command(VoiceCommand::SetAuto(false))
                    && self.command(VoiceCommand::SetProfile(profile_for(p)))
            }
        };
        if ok {
            self.ui.chosen_by_user.store(
                matches!(choice, PositionChoice::Fixed(_)),
                Ordering::Relaxed,
            );
        }
    }

    /// Background noise removal on or off.
    pub fn set_denoise(&self, on: bool) {
        self.command(VoiceCommand::SetDenoise(on));
    }

    /// `true` while comparing: the original voice, without processing.
    pub fn compare(&self, on: bool) {
        self.command(VoiceCommand::SetBypass(on));
    }

    /// The streaming phone's latest pose (`None`: no phone streams, Pose is not wanted, or none
    /// arrived yet). Reads a lock-free slot: call it at the display rate from any thread.
    pub fn latest_pose(&self) -> Option<PoseReading> {
        self.pose.slot.latest()
    }

    /// Whether the window wants the phone's pose (it is visible). The phone streams it only
    /// while this is `true` and its microphone runs; older phones never do.
    pub fn set_pose_wanted(&self, on: bool) {
        if let Some(r) = &self.running {
            r.server.set_pose_wanted(on);
        }
        // Empties the slot on the control thread, its only writer.
        let _ = self.control.send(ControlMsg::PoseWanted);
    }

    /// The streaming phone's size and name (`None`: no phone streams, or it did not say).
    pub fn phone_shape(&self) -> Option<PhoneShapeInfo> {
        self.pose.shape()
    }

    /// `false` when the streaming phone has no usable motion sensor: draw it without live
    /// tilt. `true` until it says so, and again for each new session.
    pub fn pose_supported(&self) -> bool {
        self.pose.supported()
    }

    /// The UDP port the secure server listens on (phones find it by themselves; tests,
    /// diagnostics).
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Opens a pairing window (its code goes to the view).
    pub fn open_pairing(&self) {
        if self.control.send(ControlMsg::OpenPairing).is_err() {
            warn!("the pairing window could not be opened: the receiver is stopping");
        }
    }

    /// Forgets a trusted phone; a connected one is dropped within about a second.
    pub fn forget_phone(&self, id: PhoneKey) {
        let Some(fp) = from_hex(&id.0) else {
            warn!("asked to forget a phone that is not stored");
            return;
        };
        if let Err(e) = phones::forget(&self.dir, Forget::Fingerprint(fp)) {
            warn!("{e:#}");
        }
    }

    /// The trusted phones (empty if `phones.json` cannot be read).
    pub fn phones(&self) -> Vec<PhoneEntry> {
        match phones::load(&self.dir) {
            Ok(list) => list
                .phones()
                .iter()
                .map(|p| PhoneEntry {
                    key: PhoneKey(to_hex(&p.fp)),
                    label: p.name.clone(),
                })
                .collect(),
            Err(e) => {
                warn!("{e:#}");
                Vec::new()
            }
        }
    }

    /// Whether the background threads run: how often the stats thread wrote the snapshot and
    /// how many output callbacks played (tests, diagnostics; no personal data).
    pub fn liveness(&self) -> Liveness {
        Liveness {
            snapshot_updates: self.ui.snapshot_updates.load(Ordering::Relaxed),
            output_callbacks: self
                .running
                .as_ref()
                .map_or(0, |r| r.output.health.callbacks()),
        }
    }

    /// The receiver stopped by itself (the output died, or its stats could not be written):
    /// call [`shutdown`](Self::shutdown) for the reason.
    pub fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Stops everything and waits for it. `Err` says why the session ended badly (the output
    /// stopped, or the console's record could not be written). Safe from any thread, a tokio
    /// runtime's included (the stopping runs on a thread of its own).
    pub fn shutdown(mut self) -> anyhow::Result<()> {
        match self.running.take() {
            Some(r) => stop_elsewhere(r, &self.stop),
            None => Ok(()),
        }
    }

    /// Queues a command for the voice stage: `false` when there is no stage or its queue is
    /// full (then the command is dropped and said once in the log).
    fn command(&self, c: VoiceCommand) -> bool {
        let Some(commands) = &self.commands else {
            return false;
        };
        let ok = voice::push(commands, c);
        if !ok {
            warn!("the voice processing is busy; the change was not applied");
        }
        ok
    }
}

impl Drop for ReceiverHandle {
    fn drop(&mut self) {
        if let Some(r) = self.running.take()
            && stop_elsewhere(r, &self.stop).is_err()
        {
            warn!("the receiver did not stop cleanly");
        }
    }
}

fn to_hex(bytes: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn from_hex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_can_be_shared_across_threads() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<ReceiverHandle>();
    }

    #[test]
    fn connection_states() {
        let ok = 100_000;
        assert_eq!(connection_of(true, true, ok, 0.0), Connection::Problem);
        assert_eq!(connection_of(false, false, ok, 0.0), Connection::Searching);
        assert_eq!(connection_of(false, true, ok, 0.0), Connection::Connected);
        assert_eq!(connection_of(false, true, ok, 4.9), Connection::Connected);
        assert_eq!(connection_of(false, true, ok, 5.0), Connection::Unstable);
        assert_eq!(
            connection_of(false, true, SILENT_PHONE_US, 0.0),
            Connection::Unstable
        );
    }

    #[test]
    fn meter_maps_minus_60_to_0_dbfs() {
        assert_eq!(meter_01(-80.0), 0.0);
        assert_eq!(meter_01(-60.0), 0.0);
        assert!((meter_01(-30.0) - 0.5).abs() < 1e-6);
        assert_eq!(meter_01(0.0), 1.0);
        assert_eq!(meter_01(6.0), 1.0);
    }

    #[test]
    fn meter_rises_at_once_and_falls_calmly() {
        let mut m = Meter::new();
        assert_eq!(m.update(-20.0, 0.02), -20.0);
        // One time constant later it has come down about 63 % of the way.
        let after = m.update(-80.0, METER_RELEASE_S);
        assert!((after - (-20.0 - 60.0 * 0.632)).abs() < 0.5, "{after}");
        // Never below what it is fed.
        for _ in 0..1000 {
            m.update(-80.0, 0.02);
        }
        assert!(m.db >= -80.0);
    }

    #[test]
    fn speaking_needs_200_ms_either_way() {
        let mut s = Speaking::default();
        assert!(!s.update(0.9, 0));
        assert!(!s.update(0.9, 180_000));
        assert!(s.update(0.9, 200_000));
        // A short pause between words does not turn it off.
        assert!(s.update(0.1, 220_000));
        assert!(s.update(0.9, 300_000));
        assert!(s.update(0.1, 320_000));
        assert!(s.update(0.1, 500_000));
        assert!(!s.update(0.1, 520_000));
    }

    #[test]
    fn pocket_is_processed_as_hand() {
        assert_eq!(profile_for(Position::Pocket), ProfileId::Hand);
        for p in [
            ProfileId::Ear,
            ProfileId::Hand,
            ProfileId::Table,
            ProfileId::Far,
        ] {
            assert_eq!(profile_for(position_of(p, false)), p);
        }
    }

    #[test]
    fn pocket_situation_needs_all_three() {
        assert!(pocket_situation(true, Posture::Handheld, true));
        for (near, posture, muffled) in [
            (false, Posture::Handheld, true),
            (true, Posture::Handheld, false),
            (true, Posture::LyingStill, true),
            (true, Posture::Moving, true),
            (false, Posture::LyingStill, false),
        ] {
            assert!(
                !pocket_situation(near, posture, muffled),
                "{near} {posture:?} {muffled}"
            );
        }
    }

    /// The window's pocket follows the phone's sensors and the speech level: near, held and a
    /// voice below the close-voice exit level; a pause in the speech or a Moving moment (walking)
    /// keeps it; a close voice, far, or lying flat ends it.
    #[test]
    fn pocket_watch_follows_sensors_and_voice() {
        let mut w = PocketWatch::default();
        let held = Some(Posture::Handheld);
        // Nothing known yet.
        assert!(!w.update(None, None, f32::NAN));
        // Near and held, no speech yet: not known to be muffled.
        assert!(!w.update(Some(true), held, f32::NAN));
        // A muffled voice: a pocket.
        assert!(w.update(Some(true), held, -40.0));
        // A pause, then walking: still the pocket.
        assert!(w.update(Some(true), held, f32::NAN));
        assert!(w.update(Some(true), Some(Posture::Moving), -40.0));
        // A close voice: the ear, not a pocket.
        assert!(!w.update(Some(true), held, -30.0));
        assert!(w.update(Some(true), held, -36.5));
        // Out of the pocket: far, or lying flat, forgets the voice.
        assert!(!w.update(Some(false), held, -40.0));
        assert!(!w.update(Some(true), held, f32::NAN));
        assert!(w.update(Some(true), held, -45.0));
        assert!(!w.update(Some(true), Some(Posture::LyingStill), -45.0));
        assert!(!w.update(Some(true), held, f32::NAN));
    }

    #[test]
    fn phone_key_round_trips_and_hides_itself() {
        let fp = [0xab; 32];
        let key = PhoneKey(to_hex(&fp));
        assert_eq!(from_hex(&key.0), Some(fp));
        assert_eq!(format!("{key:?}"), "PhoneKey(..)");
        assert_eq!(from_hex("zz"), None);
        assert_eq!(from_hex(&"g".repeat(64)), None);
    }
}
