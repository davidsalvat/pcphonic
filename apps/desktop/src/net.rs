//! `run` and `pair` over the phase-2 secure connection (spec §3, §4, §5, §6, §8).
//!
//! Threads:
//! - **audio**: unchanged from phase 1 ([`crate::run::Renderer`]).
//! - **tokio runtime** (2 workers, spec §4.1): the QUIC [`Server`] (its datagram tasks feed the
//!   [`EngineSink`], i.e. the engine's `NetSide`), the discovery probe responder, and a task
//!   that forwards server events to the control thread. Nothing on these workers blocks.
//! - **control** (`pcphonic-control`, std thread): everything that does file or system I/O —
//!   prints events and the pairing QR (terminal + `pair.png`), saves paired/seen phones in
//!   `phones.json`, polls that file every second (a `phones forget` drops the phone within
//!   ~1 s), polls the interfaces every 2 s (`Addresses`, mDNS, cable warning) and prints the
//!   firewall hint.
//! - **voice** (`pcphonic-voice`, phase 3, unless `--voice off`): the engine's voice stage between
//!   the network and the audio side ([`crate::voice`]), started and warmed up before the server.
//! - **keys** (`pcphonic-keys`, only when stdin is a terminal): `c` then Enter compares the
//!   original and the clean voice.
//! - **main**: the per-second stats loop of phase 1 (with `quic_rtt_us` and the `voice_*`
//!   columns), then shutdown.
//!
//! Logging: never names, addresses, fingerprints, tokens, the pairing URI or quinn error text.
//! Phone names appear on the console only (spec §4.3), made safe for the terminal.

use std::collections::HashMap;
use std::io::IsTerminal as _;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context as _;
use pcphonic_engine::{NetEvent, NetSide};
use pcphonic_proto::control::MAX_ADDRESSES;
use pcphonic_proto::{
    MAX_PAIRING_ADDRS, Majors, ModuleOpen, PairingInfo, PcId, QUIC_PORT, SUPPORTED_MAJORS,
};
use pcphonic_transport::mdns::Advertiser;
use pcphonic_transport::{
    Congestion, MIC_RESERVE_TIMEOUT, MicSink, Server, ServerEvent, ServerOptions, TrustState,
    TrustedPhone, WindowClosed, WindowTiming, run_responder,
};
use tracing::{info, warn};

use crate::cli::{self, Cc, RunArgs};
use crate::instance::InstanceLock;
use crate::netif::{self, NetIf};
use crate::paths::DataDir;
use crate::phones::{self, SeenOnDisk, printable_name};
use crate::run::{self, NetShared, Recording, SILENT_PHONE_US, end_phone_session};
use crate::{identity_store, qr, voice};

/// How often `phones.json` is checked for changes (spec §3.5: a forgotten phone drops ~1 s).
const TRUST_POLL: Duration = Duration::from_secs(1);
/// How often the interfaces are listed (spec §5.2).
const ADDR_POLL: Duration = Duration::from_secs(2);
/// A phone's `last_seen` is written at most this often.
const LAST_SEEN_EVERY: Duration = Duration::from_secs(60);
/// No phone reached the PC for this long while one was expected: print [`FIREWALL_HINT`].
const FIREWALL_HINT_AFTER: Duration = Duration::from_secs(30);
/// Granularity of the control loop.
const CONTROL_TICK: Duration = Duration::from_millis(100);

const FIREWALL_HINT: &str = "Windows may be blocking the connection: no phone has reached this PC \
yet. Check that this network is set to Private (Settings > Network & internet) and that the \
firewall allows pcphonic-desktop.";
const CABLE_DATA_WARNING: &str = "This PC is using the phone's connection for its internet, which \
may spend the phone's mobile data. Run `pcphonic-desktop cable protect` to stop that (it asks for \
admin once).";
const NO_NETWORK_FOR_CODE: &str = "Waiting for a network connection to show the code (wifi, \
Ethernet or the phone's USB cable)…";
const PAIR_HEADER: &str = "Scan this code with the PCphonic app on your phone. It changes every 2 \
minutes; the same code is saved as pair.png in the PCphonic data folder.";

/// The engine's network half behind the QUIC server ([`MicSink`]): Mic frames and ClockPongs
/// of the streaming phone go to `NetSide`, ClockPings come from it.
///
/// Called by the server's datagram tasks with its Mic lock held: atomics and the engine's
/// lock-free ring only; the only log is a rejected stream format (rare, once per open).
pub struct EngineSink {
    net: NetSide,
    shared: Arc<NetShared>,
    /// Audio arrived since the stream started (or since it last went silent).
    streaming: bool,
    last_audio_us: u64,
}

impl EngineSink {
    pub fn new(net: NetSide, shared: Arc<NetShared>) -> Self {
        Self {
            net,
            shared,
            streaming: false,
            last_audio_us: 0,
        }
    }
}

impl MicSink for EngineSink {
    fn stream_started(&mut self, open: &ModuleOpen) {
        self.streaming = false;
        if self.net.start_stream(open) {
            self.shared.session.fetch_add(1, Ordering::Relaxed);
            self.shared.connected.store(true, Ordering::Relaxed);
        } else {
            warn!("the phone sent audio in a format this PC does not play; ignoring it");
        }
    }

    fn on_datagram(&mut self, dg: &[u8], arrival_us: u64) {
        match self.net.on_quic_datagram(dg, arrival_us) {
            NetEvent::Audio => {
                self.last_audio_us = arrival_us;
                self.shared
                    .last_audio_us
                    .store(arrival_us, Ordering::Relaxed);
                if !self.streaming {
                    self.streaming = true;
                    self.shared.connected.store(true, Ordering::Relaxed);
                }
            }
            NetEvent::Pong => self.shared.publish_clock(&self.net),
            _ => {}
        }
    }

    fn make_clock_ping(&mut self, now_us: u64, out: &mut [u8]) -> usize {
        // Called at least twice a second while a phone streams: also the place to notice that
        // its audio stopped without the stream ending (as phase 1 did after 3 s of silence).
        if self.streaming && now_us.saturating_sub(self.last_audio_us) >= SILENT_PHONE_US {
            self.streaming = false;
            end_phone_session(&mut self.net, &self.shared);
        }
        self.net.make_quic_ping(now_us, out)
    }

    fn stream_ended(&mut self) {
        self.streaming = false;
        // The stream is over: a late frame of it must not play or mark the phone connected.
        self.net.stop_stream();
        self.shared.connected.store(false, Ordering::Relaxed);
        self.shared.session.fetch_add(1, Ordering::Relaxed);
    }
}

/// Removes `pair.png` when dropped: the code must not outlive the process, however it ends.
struct PngGuard<'a>(&'a DataDir);

impl Drop for PngGuard<'_> {
    fn drop(&mut self) {
        qr::remove_stale_png(self.0);
    }
}

/// The Windows computer name, shown on the phone only (sent inside QUIC, never logged).
fn pc_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "PC".to_owned())
}

fn congestion(cc: Cc) -> Congestion {
    match cc {
        Cc::Floor => Congestion::Floor,
        Cc::Default => Congestion::Default,
    }
}

/// `run` (`pairing` false) and `pair` (`pairing` true). `run` with no trusted phone opens a
/// pairing window too.
pub fn run_quic(
    args: &RunArgs,
    dir: &DataDir,
    pairing: bool,
    stop: &Arc<AtomicBool>,
) -> anyhow::Result<()> {
    // 1. Devices first: a setup problem exits with code 2 before anything is opened.
    let devs = run::check_devices()?;
    // 2. One instance, before any socket or stream.
    let _instance = InstanceLock::acquire(dir)?;
    // A code left by a crash is no longer valid; this one goes when we stop, however we stop.
    qr::remove_stale_png(dir);
    let _png = PngGuard(dir);
    let identity = identity_store::load_or_create(dir)?;
    let trusted = phones::load(dir)?;
    let pairing = pairing || trusted.phones().is_empty();

    // 3. Engine and VB-CABLE output (the server's clock is anchored to its stream).
    let voice_cfg = cli::voice_config(args);
    let run::Engine {
        net,
        audio,
        stats,
        voice: voice_parts,
    } = run::engine(args, voice_cfg)?;
    let output = run::start_output(&devs, audio, args)?;
    let shared = Arc::new(NetShared::new());

    // 3b. The voice thread, warmed up before any phone can connect, and the compare key.
    // The guard stops and joins the thread on every way out of this function, errors included.
    let voice_thread = match voice_parts {
        Some(v) => {
            let handle = voice::VoiceThread::new(
                voice::spawn_voice_thread(v.stage, v.waker, output.clock, Arc::clone(stop))?,
                Arc::clone(stop),
            );
            if std::io::stdin().is_terminal() {
                voice::spawn_console_keys(v.commands)?;
                println!("Press c then Enter to switch between the original and the clean voice.");
            }
            Some(handle)
        }
        None => {
            if args.less_delay {
                println!("--less-delay does nothing with --voice off (there is no processing)");
            }
            None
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
        Server::start(opts, Box::new(sink)).context("cannot start the secure connection")?
    };
    let port = server.local_port();
    if port != QUIC_PORT {
        warn!("the usual port is busy; using another one (phones learn it by themselves)");
    }
    start_responder(&rt, args.port, pc_id, port, majors);
    let server = Arc::new(server);

    let (ev_tx, ev_rx) = mpsc::channel();
    rt.spawn(async move {
        let mut events = events;
        while let Some(e) = events.recv().await {
            if ev_tx.send(e).is_err() {
                break;
            }
        }
    });
    let control = {
        let ctl = Control {
            dir: dir.clone(),
            server: Arc::clone(&server),
            trust,
            shared: Arc::clone(&shared),
            pairing_wanted: pairing,
            print_uri: args.print_uri,
            pairing_open: false,
            qr_addrs: Vec::new(),
            no_network_said: false,
            seen: {
                let mut s = SeenOnDisk::default();
                s.note(&trusted);
                s
            },
            phones_mtime: phones_mtime(dir),
            load_error_said: false,
            addrs: None,
            advertiser: None,
            mdns_error_said: false,
            pc_id,
            port,
            majors,
            tether_default: false,
            last_seen_written: HashMap::new(),
            expecting_since: Instant::now(),
            heard: false,
            firewall_said: false,
        };
        let stop = Arc::clone(stop);
        let handle = rt.handle().clone();
        thread::Builder::new()
            .name("pcphonic-control".into())
            .spawn(move || {
                // `open_pairing` starts its rotation task on the runtime.
                let _rt = handle.enter();
                ctl.run(&ev_rx, &stop);
            })
            .context("cannot start the control thread")?
    };
    if !pairing {
        let n = trusted.phones().len();
        println!(
            "Waiting for your phone ({n} paired). Run `pcphonic-desktop pair` to add another one."
        );
    }

    // 5. Stats loop on this thread until Ctrl+C.
    let mut rec = Recording::start(&args.out_dir, voice_cfg, args.voice.is_auto())?;
    let rows = rec.record(&stats, &shared, &output, stop);
    stop.store(true, Ordering::Relaxed);

    // 6. Shutdown: phones are told the PC is stopping (they keep searching quietly).
    if control.join().is_err() {
        warn!("the control thread panicked");
    }
    // Joined here, before the server goes: it sees `stop` within one park (5 ms).
    drop(voice_thread);
    match Arc::try_unwrap(server) {
        Ok(server) => rt.block_on(server.shutdown()),
        Err(_) => warn!("the secure connection could not be closed cleanly"),
    }
    rt.shutdown_timeout(Duration::from_secs(1));
    let rows = rows?;
    rec.finish(
        args,
        &devs,
        output,
        &rows,
        serde_json::json!({
            "kind": "quic",
            "cc": format!("{:?}", args.cc).to_lowercase(),
        }),
    )
}

/// The discovery responder on UDP `probe_port` (47800): answers probes carrying our id. If the
/// port is taken, phones still find the PC by mDNS and remembered addresses.
fn start_responder(
    rt: &tokio::runtime::Runtime,
    probe_port: u16,
    pc_id: PcId,
    quic_port: u16,
    majors: Majors,
) {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, probe_port))
        .and_then(|s| s.set_nonblocking(true).map(|()| s))
        .and_then(|s| {
            let _rt = rt.enter();
            tokio::net::UdpSocket::from_std(s)
        });
    match socket {
        Ok(socket) => {
            rt.spawn(run_responder(
                socket,
                pc_id,
                Arc::new(AtomicU16::new(quic_port)),
                majors,
            ));
        }
        Err(e) => warn!(
            "the discovery port is busy ({}); phones will find this PC by its name on the \
             network instead",
            e.kind()
        ),
    }
}

/// `phones.json`'s modification time (`None`: no file).
fn phones_mtime(dir: &DataDir) -> Option<SystemTime> {
    std::fs::metadata(dir.phones())
        .and_then(|m| m.modified())
        .ok()
}

/// Whether the firewall hint is due: a phone was expected (pairing window open, or phones
/// trusted), none reached the PC, for [`FIREWALL_HINT_AFTER`].
fn firewall_hint_due(expected: bool, heard: bool, waited: Duration) -> bool {
    expected && !heard && waited >= FIREWALL_HINT_AFTER
}

/// Whether a phone's `last_seen` should be written now.
fn last_seen_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|t| now.duration_since(t) >= LAST_SEEN_EVERY)
}

/// The control thread's state.
struct Control {
    dir: DataDir,
    server: Arc<Server>,
    trust: Arc<TrustState>,
    shared: Arc<NetShared>,
    /// A pairing window should be open (`pair`, or `run` with no phone) until it closes.
    pairing_wanted: bool,
    /// `--print-uri`: print the pairing link under the code (development clients).
    print_uri: bool,
    pairing_open: bool,
    /// The addresses in the QR on screen.
    qr_addrs: Vec<IpAddr>,
    no_network_said: bool,
    seen: SeenOnDisk,
    phones_mtime: Option<SystemTime>,
    load_error_said: bool,
    /// The addresses last given to the server (`None`: never).
    addrs: Option<Vec<IpAddr>>,
    advertiser: Option<Advertiser>,
    mdns_error_said: bool,
    pc_id: PcId,
    port: u16,
    majors: Majors,
    tether_default: bool,
    last_seen_written: HashMap<[u8; 32], Instant>,
    /// Since when a phone has been expected without one arriving.
    expecting_since: Instant,
    heard: bool,
    firewall_said: bool,
}

impl Control {
    fn run(mut self, events: &Receiver<ServerEvent>, stop: &AtomicBool) {
        // Addresses at start-up, before any phone connects (and before the QR is drawn).
        self.poll_addresses();
        let mut next_trust = Instant::now() + TRUST_POLL;
        let mut next_addrs = Instant::now() + ADDR_POLL;
        while !stop.load(Ordering::Relaxed) {
            match events.recv_timeout(CONTROL_TICK) {
                Ok(e) => self.on_event(e),
                Err(RecvTimeoutError::Timeout) => {}
                // The server is gone (shutting down): keep polling until `stop`.
                Err(RecvTimeoutError::Disconnected) => thread::sleep(CONTROL_TICK),
            }
            let now = Instant::now();
            if now >= next_trust {
                next_trust = now + TRUST_POLL;
                self.poll_trust();
                self.publish_quic_rtt();
                self.maybe_firewall_hint();
            }
            if now >= next_addrs {
                // Handle a pending `PairingClosed` first, so a window that just closed by
                // itself (e.g. too many wrong codes) is never re-opened by an address change.
                while let Ok(e) = events.try_recv() {
                    self.on_event(e);
                }
                next_addrs = now + ADDR_POLL;
                self.poll_addresses();
            }
        }
        if self.pairing_open {
            self.server.close_pairing();
        }
        qr::remove_stale_png(&self.dir);
        if let Some(adv) = self.advertiser.take() {
            adv.stop();
        }
    }

    fn on_event(&mut self, e: ServerEvent) {
        match e {
            ServerEvent::PairingCode(info) => self.show_code(&info),
            ServerEvent::PairingClosed(why) => {
                self.pairing_open = false;
                self.pairing_wanted = false;
                self.shared.quiet.store(false, Ordering::Relaxed);
                qr::remove_stale_png(&self.dir);
                if why == WindowClosed::TooManyFailures {
                    println!("Too many wrong codes — run `pair` again");
                }
            }
            ServerEvent::Paired(phone) => {
                self.heard = true;
                println!("Paired: {}", printable_name(&phone.name));
                self.save_paired(phone);
            }
            ServerEvent::Connected { fp, name } => {
                self.heard = true;
                println!("Phone connected: {}", printable_name(&name));
                self.save_seen(&fp);
            }
            ServerEvent::Disconnected { fp, name } => {
                println!("Phone disconnected: {}", printable_name(&name));
                self.save_seen(&fp);
            }
            ServerEvent::MicStarted { .. } => println!("The phone's microphone is on"),
            ServerEvent::MicStopped { .. } => println!("The phone's microphone is off"),
            // The console never asks for Pose (`set_pose_wanted` is never called here), and it
            // draws no phone: nothing to do. Never logged (the model is personal data).
            ServerEvent::PoseSample { .. }
            | ServerEvent::PhoneShape { .. }
            | ServerEvent::PoseUnsupported { .. } => {}
        }
    }

    /// Clears the console, draws the code and writes `pair.png`. The URI (it holds the token)
    /// is never logged.
    fn show_code(&mut self, info: &PairingInfo) {
        self.pairing_open = true;
        let Ok(uri) = info.to_uri() else {
            warn!("the pairing code could not be built");
            return;
        };
        self.shared.quiet.store(true, Ordering::Relaxed);
        match qr::terminal(&uri) {
            // Clear the screen and go home (Windows Terminal and Windows 10+ consoles).
            Ok(art) => println!("\x1b[2J\x1b[H{PAIR_HEADER}\n{art}"),
            Err(e) => warn!("the pairing code could not be drawn: {e:#}"),
        }
        if self.print_uri {
            // Console only (stdout), like the code itself; never through `tracing`.
            println!("Pairing link: {uri}");
        }
        if let Err(e) = qr::write_png(&uri, &self.dir.pair_png()) {
            warn!("{e:#}");
        }
    }

    fn save_paired(&mut self, phone: TrustedPhone) {
        let fp = phone.fp;
        match phones::record_paired(&self.dir, phone) {
            Ok(list) => {
                self.seen.note(&list);
                self.last_seen_written.insert(fp, Instant::now());
            }
            Err(e) => warn!("the new phone could not be saved: {e:#}"),
        }
    }

    fn save_seen(&mut self, fp: &[u8; 32]) {
        let now = Instant::now();
        if !last_seen_due(self.last_seen_written.get(fp).copied(), now) {
            return;
        }
        let unix = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        match phones::record_seen(&self.dir, fp, unix) {
            Ok(list) => {
                // Only after a good write: a failed one is retried at the next event.
                self.last_seen_written.insert(*fp, now);
                self.seen.note(&list);
            }
            Err(e) => warn!("when the phone was last seen could not be saved: {e:#}"),
        }
    }

    /// `phones.json` changed (a `phones forget`, `reset`, or our own write): trust what it
    /// says, plus phones paired a moment ago that are not written yet.
    fn poll_trust(&mut self) {
        let mtime = phones_mtime(&self.dir);
        if mtime == self.phones_mtime {
            return;
        }
        match phones::load(&self.dir) {
            Ok(disk) => {
                // Remembered only after a good read: a failed one (e.g. caught mid-rename) is
                // retried next second, so a `forget` is never missed.
                self.phones_mtime = mtime;
                self.load_error_said = false;
                // Merged against the live list under the trust lock: a phone the server pairs
                // at this very moment is seen by the merge and kept (never told it was
                // forgotten).
                let seen = &self.seen;
                self.server
                    .reload_trust_with(|memory| seen.merge(&disk, memory));
                self.seen.note(&disk);
            }
            Err(e) if !self.load_error_said => {
                self.load_error_said = true;
                warn!("{e:#}; the phones trusted until now stay trusted");
            }
            Err(_) => {}
        }
    }

    fn publish_quic_rtt(&self) {
        let rtt = self
            .server
            .mic_rtt()
            .map_or(-1, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX));
        self.shared.quic_rtt_us.store(rtt, Ordering::Relaxed);
    }

    fn maybe_firewall_hint(&mut self) {
        let expected = self.pairing_open || !self.trust.with_list(|l| l.phones().is_empty());
        if !expected {
            self.expecting_since = Instant::now();
            return;
        }
        if !self.firewall_said
            && firewall_hint_due(expected, self.heard, self.expecting_since.elapsed())
        {
            self.firewall_said = true;
            println!("{FIREWALL_HINT}");
        }
    }

    /// Lists the interfaces: addresses to the server (and so to the phones) and to mDNS when
    /// they change, the pairing window opened or redrawn with current addresses, and the cable
    /// data warning when the phone's cable starts carrying the PC's internet.
    fn poll_addresses(&mut self) {
        let ifs = netif::list();
        self.update_addresses(&ifs);
        self.update_pairing(&ifs);
        let tether_default = netif::tether_carries_default_route(&ifs);
        if tether_default && !self.tether_default {
            println!("{CABLE_DATA_WARNING}");
        }
        self.tether_default = tether_default;
    }

    fn update_addresses(&mut self, ifs: &[NetIf]) {
        let addrs = netif::advertised_addrs(ifs, MAX_ADDRESSES);
        if self.addrs.as_ref() == Some(&addrs) {
            return;
        }
        self.server.set_addresses(addrs.clone());
        // mDNS with no address would mean "every address" (public ones too): keep the last.
        if !addrs.is_empty() {
            let result = match &mut self.advertiser {
                Some(adv) => adv.update(&addrs),
                None => Advertiser::start(self.pc_id, self.port, self.majors, &addrs)
                    .map(|adv| self.advertiser = Some(adv)),
            };
            if result.is_err() && !self.mdns_error_said {
                self.mdns_error_said = true;
                warn!(
                    "the announcement on the local network failed; phones will look for this PC \
                     by discovery and remembered addresses"
                );
            }
        }
        self.addrs = Some(addrs);
    }

    fn update_pairing(&mut self, ifs: &[NetIf]) {
        if !self.pairing_wanted {
            return;
        }
        // The server closed the window by itself (pairing done or too many wrong codes) and its
        // event is still on the way: never re-open it.
        if self.pairing_open && !self.trust.window_open() {
            return;
        }
        let qr_addrs = netif::advertised_addrs(ifs, MAX_PAIRING_ADDRS);
        if qr_addrs.is_empty() {
            if !self.pairing_open && !self.no_network_said {
                self.no_network_said = true;
                println!("{NO_NETWORK_FOR_CODE}");
            }
            return;
        }
        if !self.pairing_open || qr_addrs != self.qr_addrs {
            self.qr_addrs = qr_addrs.clone();
            self.expecting_since = Instant::now();
            info!("pairing window open");
            // Draws through `ServerEvent::PairingCode`.
            let _ = self.server.open_pairing(qr_addrs);
            self.pairing_open = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use pcphonic_engine::{ReceiverConfig, receiver};
    use pcphonic_proto::datagram::{MicHeader, encode_clock_pong, encode_mic};
    use pcphonic_proto::{CODEC_PCM_I16LE, Datagram, ModuleId};

    use super::*;

    fn sink() -> (EngineSink, Arc<NetShared>, Arc<pcphonic_engine::Stats>) {
        let (net, _audio, stats) = receiver(ReceiverConfig {
            frame_len: run::FRAME_LEN,
            target_frames: 2,
            capacity_frames: 64,
            correction_interval: 1_000,
        });
        let shared = Arc::new(NetShared::new());
        (EngineSink::new(net, Arc::clone(&shared)), shared, stats)
    }

    fn open(rate: u32) -> ModuleOpen {
        ModuleOpen {
            module: ModuleId::Mic as u8,
            sample_rate: rate,
            samples_per_frame: run::FRAME_LEN as u16,
            codec: CODEC_PCM_I16LE,
        }
    }

    fn frame(seq: u32) -> Vec<u8> {
        let h = MicHeader {
            seq,
            capture_time_us: 0,
            send_time_us: 0,
            codec: CODEC_PCM_I16LE,
            samples: run::FRAME_LEN as u16,
        };
        let mut out = vec![0u8; 1100];
        let n = encode_mic(&h, &[5; run::FRAME_LEN], &mut out).unwrap();
        out.truncate(n);
        out
    }

    #[test]
    fn engine_sink_plays_a_started_stream_and_ends_it() {
        let (mut s, shared, stats) = sink();
        let session = || shared.session.load(Ordering::Relaxed);
        s.stream_started(&open(48_000));
        assert_eq!(session(), 1);
        assert!(shared.connected.load(Ordering::Relaxed));
        s.on_datagram(&frame(0), 1_000_000);
        s.on_datagram(&frame(1), 1_010_000);
        assert_eq!(stats.received.load(Ordering::Relaxed), 2);
        assert_eq!(shared.last_audio_us.load(Ordering::Relaxed), 1_010_000);
        s.stream_ended();
        assert_eq!(session(), 2);
        assert!(!shared.connected.load(Ordering::Relaxed));
        // A late frame of the ended stream neither plays nor marks the phone connected.
        s.on_datagram(&frame(2), 1_020_000);
        assert_eq!(stats.received.load(Ordering::Relaxed), 2);
        assert!(!shared.connected.load(Ordering::Relaxed));
    }

    #[test]
    fn engine_sink_refuses_a_format_it_cannot_play() {
        let (mut s, shared, stats) = sink();
        s.stream_started(&open(44_100));
        assert_eq!(shared.session.load(Ordering::Relaxed), 0);
        s.on_datagram(&frame(0), 1_000);
        assert_eq!(stats.received.load(Ordering::Relaxed), 0);
        assert_eq!(stats.ignored.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn engine_sink_pings_and_absorbs_pongs() {
        let (mut s, shared, _stats) = sink();
        s.stream_started(&open(48_000));
        let mut buf = [0u8; 64];
        let n = s.make_clock_ping(1_000, &mut buf);
        assert!(matches!(
            pcphonic_proto::datagram::decode(&buf[..n]),
            Ok(Datagram::ClockPing { t0: 1_000, .. })
        ));
        let mut pong = [0u8; 64];
        let n = encode_clock_pong(0, 1_000, 5_003_000, 5_003_050, &mut pong).unwrap();
        s.on_datagram(&pong[..n], 5_050);
        assert!(shared.clock_rtt_us.load(Ordering::Relaxed) >= 0);
    }

    #[test]
    fn engine_sink_ends_a_silent_stream_once_and_resumes() {
        let (mut s, shared, stats) = sink();
        let mut buf = [0u8; 64];
        s.stream_started(&open(48_000));
        s.on_datagram(&frame(0), 1_000_000);
        // 2.9 s later: still streaming.
        s.make_clock_ping(3_900_000, &mut buf);
        assert_eq!(shared.session.load(Ordering::Relaxed), 1);
        // 3 s of silence: the session ends (once).
        s.make_clock_ping(4_000_000, &mut buf);
        s.make_clock_ping(4_500_000, &mut buf);
        assert_eq!(shared.session.load(Ordering::Relaxed), 2);
        assert!(!shared.connected.load(Ordering::Relaxed));
        // The phone's audio comes back without a new open: it plays again.
        s.on_datagram(&frame(400), 4_600_000);
        assert!(shared.connected.load(Ordering::Relaxed));
        assert_eq!(stats.received.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn firewall_hint_needs_an_expected_phone_and_30_s() {
        let s30 = Duration::from_secs(30);
        assert!(firewall_hint_due(true, false, s30));
        assert!(!firewall_hint_due(true, false, Duration::from_secs(29)));
        assert!(!firewall_hint_due(false, false, s30), "nobody expected");
        assert!(!firewall_hint_due(true, true, s30), "a phone got through");
    }

    #[test]
    fn last_seen_written_at_most_once_a_minute() {
        let t = Instant::now();
        assert!(last_seen_due(None, t));
        assert!(!last_seen_due(Some(t), t + Duration::from_secs(59)));
        assert!(last_seen_due(Some(t), t + Duration::from_secs(60)));
    }

    #[test]
    fn pc_name_is_never_empty() {
        assert!(!pc_name().trim().is_empty());
    }
}
