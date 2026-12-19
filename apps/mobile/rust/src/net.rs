//! The phase-2 engine's "net" thread: a tokio current-thread runtime running the
//! [`Supervisor`], which finds the trusted PC, keeps the QUIC session alive and drives the
//! microphone (spec §4.2, §4.5–§4.7, §5, §6).
//!
//! - **Search**: happy eyeballs over the candidate addresses (cable first, then last known, then
//!   mDNS from Kotlin and broadcast-probe replies), on the [`Backoff`] schedule; probes go to
//!   every wifi/tether interface's directed broadcast address at [`probe_interval`]. A network
//!   change, a new candidate or the screen turning on retries at once.
//! - **Session**: `ModuleOpen{Mic}` right after connecting; `Open` opens the capture (an
//!   unsolicited `Open` is an offer: answered with `ModuleOpen`; a second `Open` changes
//!   nothing), `Busy` closes it and waits connected. The PC pings at least once a second, so
//!   3 s without any datagram from it (or the connection closing, or `Bye{PcStopping}`) means
//!   it is away: back to searching, capture closed 5 s later. `Bye{Forgotten}` (or three
//!   handshakes refused in a row) and version mismatches stop the search for good.
//! - **Path changes**: `network_changed` rebinds the endpoint so quinn migrates the path, and
//!   opens a fresh connection if nothing arrives within 1 s. While a tethering link is up and
//!   the session is not on it, the PC is probed there and a working cable connection replaces
//!   the wifi one (make-before-break: the new connection is ready before the old one goes).
//!
//! - **Pose** (minor 2): each new connection gets `PhoneShape` once and is handed to the pose
//!   thread ([`PoseShared::set_connection`]), which streams while the PC wants it and the
//!   capture is on. A phone without motion sensors answers the PC's first `PoseWanted{on}` on
//!   each connection with `ModuleState{Pose, Unsupported}`.
//!
//! The capture callback never touches this thread; the send thread gets the connection through
//! [`SendShared::set_connection`]. Nothing here logs addresses, names or fingerprints.

use std::collections::hash_map::RandomState;
use std::future::Future;
use std::hash::BuildHasher;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pcphonic_diagnostics::{Context, run_all};
use pcphonic_proto::datagram::event_kind;
use pcphonic_proto::wire::{MAX_FRAME_SAMPLES, SAMPLE_RATE};
use pcphonic_proto::{
    ByeReason, CODEC_PCM_I16LE, DISCOVERY_PORT, Majors, ModState, ModuleId, ModuleOpen, PcId,
    SUPPORTED_MAJORS,
};
use pcphonic_transport::server::MIN_MIC_DATAGRAM;
use pcphonic_transport::{
    Backoff, CandidateSet, ClientOptions, Congestion, ConnectError, Identity, Next, PcTarget,
    PhoneEndpoint, PhoneEvent, PhoneSession, Prober, Source, directed_broadcast, probe_interval,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle as TaskHandle;
use tracing::{debug, info, warn};

use crate::api::{Diagnostic, EngineError, EngineState, EngineStats, InterfaceKind};
use crate::capture::CaptureCounters;
use crate::clock;
use crate::mic::{MicControl, MicInfo, MicWiring};
use crate::pose::SensorFactory;
use crate::sendloop::{self, EVENT_FLUSH_WAIT, PoseShared, SendShared};

/// What the phone asks for when it opens the Mic: 48 kHz, 10 ms frames, PCM.
pub const MIC_OPEN: ModuleOpen = ModuleOpen {
    module: ModuleId::Mic as u8,
    sample_rate: SAMPLE_RATE,
    // 480 fits in u16.
    samples_per_frame: MAX_FRAME_SAMPLES as u16,
    codec: CODEC_PCM_I16LE,
};

/// The engine's timings (spec §4.7). Tests may shorten some of them.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// No datagram from the PC for this long: it is away.
    pub pc_loss: Duration,
    /// The capture stops after the PC has been away this long.
    pub capture_off: Duration,
    /// After a rebind, no datagram within this long opens a fresh connection.
    pub rebind_check: Duration,
    /// Handshakes refused by the genuine PC in a row before the phone counts as forgotten.
    pub forgotten_after: u32,
    /// Diagnostics are shown after searching this long (spec §5.3).
    pub diagnose_after: Duration,
    /// How often the supervisor checks the clock-driven rules.
    pub tick: Duration,
}

impl Timing {
    pub const PRODUCTION: Self = Self {
        pc_loss: Duration::from_secs(3),
        capture_off: Duration::from_secs(5),
        rebind_check: Duration::from_secs(1),
        forgotten_after: 3,
        diagnose_after: Duration::from_secs(10),
        tick: Duration::from_millis(100),
    };
}

/// One of the phone's network interfaces, as Kotlin listed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Iface {
    pub ip: IpAddr,
    pub prefix_len: u8,
    pub kind: InterfaceKind,
}

impl Iface {
    fn v4(&self) -> Option<Ipv4Addr> {
        match self.ip {
            IpAddr::V4(v4) => Some(v4),
            IpAddr::V6(_) => None,
        }
    }

    /// Whether `ip` lies in this interface's IPv4 subnet.
    fn contains(&self, ip: IpAddr) -> bool {
        let (Some(own), IpAddr::V4(other)) = (self.v4(), ip) else {
            return false;
        };
        let mask = mask(self.prefix_len);
        u32::from(own) & mask == u32::from(other) & mask
    }
}

/// The IPv4 netmask of a prefix length (clamped to 32).
fn mask(prefix_len: u8) -> u32 {
    match prefix_len {
        0 => 0,
        p => u32::MAX << (32 - u32::from(p.min(32))),
    }
}

fn has_kind(ifaces: &[Iface], kind: InterfaceKind) -> bool {
    ifaces.iter().any(|i| i.kind == kind && i.v4().is_some())
}

/// Whether `ip` is reached over the USB tethering link.
fn in_tether(ifaces: &[Iface], ip: IpAddr) -> bool {
    ifaces
        .iter()
        .any(|i| i.kind == InterfaceKind::Tether && i.contains(ip))
}

/// An address on the tethering link is a cable candidate, whoever reported it.
fn source_for(ifaces: &[Iface], ip: IpAddr, otherwise: Source) -> Source {
    if in_tether(ifaces, ip) {
        Source::Cable
    } else {
        otherwise
    }
}

/// Where broadcast probes go: each wifi (unless `tether_only`) and tether interface's directed
/// broadcast address, discovery port.
pub fn probe_targets(ifaces: &[Iface], tether_only: bool) -> Vec<SocketAddr> {
    ifaces
        .iter()
        .filter(|i| match i.kind {
            InterfaceKind::Tether => true,
            InterfaceKind::Wifi => !tether_only,
            InterfaceKind::Other => false,
        })
        .filter_map(|i| directed_broadcast(i.v4()?, i.prefix_len))
        .map(|b| SocketAddr::from((b, DISCOVERY_PORT)))
        .collect()
}

/// What the troubleshooting checks say about a failed search or pairing (spec §5.3, §6): the
/// first problem the phone can name, if any. The PC's own masks are unknown, so each PC
/// address goes in with mask `255.255.255.255` ("PC address inside the phone's subnet").
pub fn diagnose(
    ifaces: &[Iface],
    pc_ips: &[IpAddr],
    pc_answered: Option<bool>,
    tether_silent_secs: Option<u32>,
) -> Option<Diagnostic> {
    let wifi = ifaces
        .iter()
        .find(|i| i.kind == InterfaceKind::Wifi && i.v4().is_some());
    let tether = has_kind(ifaces, InterfaceKind::Tether);
    let ctx = Context {
        phone_net: wifi.and_then(|i| Some((i.v4()?, Ipv4Addr::from(mask(i.prefix_len))))),
        pc_nets: pc_ips
            .iter()
            .filter_map(|ip| match ip {
                IpAddr::V4(v4) => Some((*v4, Ipv4Addr::BROADCAST)),
                IpAddr::V6(_) => None,
            })
            .collect(),
        // On cable only, "no wifi" is not the problem.
        phone_on_wifi: match (wifi.is_some(), tether) {
            (true, _) => Some(true),
            (false, true) => None,
            (false, false) => Some(false),
        },
        pc_answered,
        tether_silent_secs,
        ..Context::default()
    };
    run_all(&ctx).into_iter().find_map(|(id, _)| match id {
        "phone_no_wifi" => Some(Diagnostic::PhoneNotOnWifi),
        "charge_only_cable" => Some(Diagnostic::ChargeOnlyCable),
        "different_networks" => Some(Diagnostic::DifferentNetworks),
        "router_isolation" => Some(Diagnostic::RouterIsolation),
        _ => None,
    })
}

/// Takes the PC's `Addresses` message into `c`: they replace the last-known candidates (those
/// on the tethering link become cable ones). `false`, and nothing changes, for port 0 or an empty list: such a
/// message cannot be connected to (Task 1's rule for receivers).
fn apply_addresses(c: &mut CandidateSet, ifaces: &[Iface], port: u16, addrs: &[IpAddr]) -> bool {
    if port == 0 || addrs.is_empty() {
        return false;
    }
    let new: Vec<SocketAddr> = addrs.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
    c.set_last_known(&new);
    for a in new {
        c.add(a, source_for(ifaces, a.ip(), Source::LastKnown));
    }
    true
}

/// Takes a broadcast-probe answer into `c`. `true` only when it is news worth a new connection
/// attempt: an address that grows the set, or a better source for a known one. An answer that
/// replaces another probe answer (a flood of forged ones, a full set) is not.
fn add_probe_answer(c: &mut CandidateSet, ifaces: &[Iface], addr: SocketAddr) -> bool {
    let known = c.ordered().contains(&addr);
    let (before, len) = (c.clone(), c.len());
    c.add(addr, source_for(ifaces, addr.ip(), Source::Probe));
    *c != before && (known || c.len() > len)
}

/// A random 64-bit value (probe nonces, backoff seed). `RandomState` keys come from the OS
/// random source; nonces only stop a host that cannot see the probe from forging a reply.
pub fn random_u64() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    RandomState::new().hash_one(COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// The trusted PC this engine connects to.
#[derive(Clone)]
pub struct PcInfo {
    pub fp: [u8; 32],
    pub port: u16,
    pub addrs: Vec<IpAddr>,
    pub majors: Option<Majors>,
}

/// Commands from the API to the net thread.
#[derive(Debug)]
pub enum Cmd {
    /// Addresses mDNS found for this PC.
    AddCandidates(Vec<SocketAddr>),
    NetworkChanged(Vec<Iface>),
    ScreenOn,
    /// Tests: open a fresh connection to replace the live one (the rebind path's move).
    #[cfg(test)]
    ReplaceConnection,
    Stop,
}

/// What `stats` reports, written by the net thread.
#[derive(Debug, Clone)]
struct StatusInner {
    state: EngineState,
    pc_addresses: Vec<String>,
    pc_port: u16,
    rtt_us: u64,
    cable: bool,
    diagnostic: Option<Diagnostic>,
}

/// Status shared between the net thread and `stats` (each holds the lock for a moment).
struct Status(Mutex<StatusInner>);

impl Status {
    fn lock(&self) -> MutexGuard<'_, StatusInner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_state(&self, state: EngineState) {
        let mut s = self.lock();
        if s.state != state {
            info!(?state, "engine state");
            s.state = state;
        }
    }
}

type Attempt = Pin<Box<dyn Future<Output = Result<PhoneSession, ConnectError>> + Send>>;

/// Awaits `f` if there is one; never completes otherwise.
async fn maybe<T>(f: &mut Option<Pin<Box<dyn Future<Output = T> + Send>>>) -> T {
    match f {
        Some(f) => f.await,
        None => std::future::pending().await,
    }
}

/// [`maybe`] for an attempt taken out of its slot.
async fn maybe_owned(mut f: Option<Attempt>) -> Result<PhoneSession, ConnectError> {
    maybe(&mut f).await
}

/// Longest wait for a replacement connection once the old one is gone: one handshake (2 s)
/// plus the PC's `Hello` (3 s).
const REPLACEMENT_WAIT: Duration = Duration::from_secs(5);

/// The broadcast probe of one search (or of the tether link while connected): a task that
/// probes and forwards every reply.
struct ProbeRun {
    task: Option<TaskHandle<()>>,
    tx: UnboundedSender<(SocketAddr, Majors)>,
    rx: UnboundedReceiver<(SocketAddr, Majors)>,
}

impl ProbeRun {
    fn new() -> Self {
        let (tx, rx) = unbounded_channel();
        Self { task: None, tx, rx }
    }

    /// (Re)starts probing `targets` at once (nothing when there are none).
    fn start(&mut self, targets: Vec<SocketAddr>, pc_id: PcId) {
        self.stop();
        if !targets.is_empty() {
            self.task = Some(tokio::spawn(probe_loop(targets, pc_id, self.tx.clone())));
        }
    }

    fn stop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}

impl Drop for ProbeRun {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn probe_loop(
    targets: Vec<SocketAddr>,
    pc_id: PcId,
    tx: UnboundedSender<(SocketAddr, Majors)>,
) {
    let prober = match Prober::bind() {
        Ok(p) => p,
        Err(_) => {
            debug!("cannot open the discovery socket");
            return;
        }
    };
    let started = Instant::now();
    loop {
        let nonce = random_u64();
        prober.send(&targets, pc_id, nonce).await;
        let until = Instant::now() + probe_interval(started.elapsed());
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match prober.recv_reply(nonce, left).await {
                Some(reply) => {
                    if tx.send(reply).is_err() {
                        return;
                    }
                }
                None => break,
            }
        }
    }
}

/// Counts handshakes refused by the genuine PC in a row (anything else breaks the streak).
#[derive(Debug)]
struct ForgottenStreak {
    n: u32,
    limit: u32,
}

impl ForgottenStreak {
    /// Records one failed attempt; `true` once `limit` refusals came in a row, or at once when
    /// the PC said `Bye{Forgotten}` (spec §3.5).
    fn record(&mut self, e: ConnectError) -> bool {
        if e == ConnectError::SaidForgotten {
            return true;
        }
        if e == ConnectError::Forgotten {
            self.n += 1;
        } else {
            self.n = 0;
        }
        self.n >= self.limit
    }
}

/// The microphone, used from the net thread through `spawn_blocking` (opening AAudio blocks).
#[derive(Clone)]
struct Mic(Arc<Mutex<Box<dyn MicControl>>>);

impl Mic {
    async fn call<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut dyn MicControl) -> R + Send + 'static,
    ) -> Option<R> {
        let m = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || {
            let mut g = m.lock().unwrap_or_else(PoisonError::into_inner);
            f(g.as_mut())
        })
        .await
        .ok()
    }
}

enum SearchEnd {
    Connected(PhoneSession),
    Stop,
    Terminal(EngineState),
}

enum SessionEnd {
    Lost,
    Stop,
    Terminal(EngineState),
}

struct Supervisor {
    ep: Arc<PhoneEndpoint>,
    pc: PcInfo,
    pc_id: PcId,
    candidates: CandidateSet,
    ifaces: Vec<Iface>,
    backoff: Backoff,
    /// Origin of the backoff's clock.
    epoch: Instant,
    streak: ForgottenStreak,
    mic: Mic,
    capture_on: bool,
    send: Arc<SendShared>,
    /// The pose thread's connection, microphone flag and sensor answer.
    pose: Arc<PoseShared>,
    /// For `PhoneShape`: the device name (never logged) and the screen size, tenths of a mm.
    device_name: String,
    screen: (u16, u16),
    /// This connection's PC was told there is no motion sensor.
    pose_answered: bool,
    status: Arc<Status>,
    cmds: UnboundedReceiver<Cmd>,
    timing: Timing,
    ever_connected: bool,
    away_since: Option<Instant>,
    /// Any probe reply or TLS response from the PC during the current search.
    pc_answered: bool,
    /// Since when a tethering link is up, and whether the PC answered on it.
    tether_since: Option<Instant>,
    tether_answered: bool,
}

impl Supervisor {
    async fn run(mut self) {
        loop {
            let end = match self.search().await {
                SearchEnd::Connected(s) => self.connected(s).await,
                SearchEnd::Stop => SessionEnd::Stop,
                SearchEnd::Terminal(state) => SessionEnd::Terminal(state),
            };
            self.send.set_connection(None);
            self.pose.set_connection(None);
            match end {
                SessionEnd::Lost => {
                    info!("the computer went away; searching again");
                    // Kept if already set: a PC that connects but cannot take the Mic does
                    // not postpone the capture turning off.
                    self.away_since.get_or_insert_with(Instant::now);
                }
                SessionEnd::Stop => break,
                SessionEnd::Terminal(state) => {
                    self.close_capture().await;
                    self.status.set_state(state);
                    // The search is over; wait for `stop`.
                    while let Some(cmd) = self.cmds.recv().await {
                        if matches!(cmd, Cmd::Stop) {
                            break;
                        }
                    }
                    break;
                }
            }
        }
        self.close_capture().await;
    }

    fn target(&self) -> PcTarget {
        PcTarget {
            fp: self.pc.fp,
            majors: self.pc.majors,
        }
    }

    fn attempt(&self, candidates: CandidateSet) -> Attempt {
        let ep = Arc::clone(&self.ep);
        let pc = self.target();
        Box::pin(async move { ep.connect(&pc, &candidates).await })
    }

    /// Only the candidates on the tethering link.
    fn cable_candidates(&self) -> CandidateSet {
        let mut c = CandidateSet::new();
        for a in self.candidates.ordered() {
            if in_tether(&self.ifaces, a.ip()) {
                c.add(a, Source::Cable);
            }
        }
        c
    }

    /// Adds `addr`; `true` if the set changed (a new address, or a better source).
    fn add_candidate(&mut self, addr: SocketAddr, src: Source) -> bool {
        let before = self.candidates.clone();
        self.candidates
            .add(addr, source_for(&self.ifaces, addr.ip(), src));
        self.candidates != before
    }

    /// When to attempt next; `None` once the search has run for 30 minutes.
    fn schedule(&mut self) -> Option<Instant> {
        match self.backoff.next(self.epoch.elapsed()) {
            Next::Wait(d) => Some(Instant::now() + d),
            Next::GiveUp => None,
        }
    }

    fn apply_interfaces(&mut self, ifaces: Vec<Iface>) {
        let had = has_kind(&self.ifaces, InterfaceKind::Tether);
        self.ifaces = ifaces;
        let has = has_kind(&self.ifaces, InterfaceKind::Tether);
        if has && !had {
            info!("tethering link up");
            self.tether_since = Some(Instant::now());
            self.tether_answered = false;
        } else if !has {
            self.tether_since = None;
        }
        // Known addresses now on the tethering link become cable candidates.
        for a in self.candidates.ordered() {
            self.add_candidate(a, Source::LastKnown);
        }
    }

    fn rebind(&self) {
        if self.ep.rebind().is_err() {
            debug!("cannot move to a fresh network socket");
        }
    }

    fn tether_silent_secs(&self) -> Option<u32> {
        let since = self.tether_since?;
        Some(if self.tether_answered {
            0
        } else {
            u32::try_from(since.elapsed().as_secs()).unwrap_or(u32::MAX)
        })
    }

    fn note_answer_from(&mut self, ip: IpAddr) {
        self.pc_answered = true;
        if in_tether(&self.ifaces, ip) {
            self.tether_answered = true;
        }
    }

    async fn close_capture(&mut self) {
        if self.capture_on {
            self.mic.call(|m| m.close()).await;
            self.capture_on = false;
            self.pose.set_mic_on(false);
        }
    }

    async fn open_capture(&mut self) -> Result<(), EngineError> {
        if !self.capture_on {
            match self
                .mic
                .call(|m| if m.is_open() { Ok(()) } else { m.open() })
                .await
            {
                Some(Ok(())) => {
                    self.capture_on = true;
                    self.pose.set_mic_on(true);
                }
                Some(Err(e)) => return Err(e),
                None => return Err(EngineError::Audio("the microphone task failed".into())),
            }
        }
        Ok(())
    }

    /// Searches until connected, stopped, or the search ends for good.
    async fn search(&mut self) -> SearchEnd {
        self.status.set_state(if self.ever_connected {
            EngineState::PcAway
        } else {
            EngineState::Searching
        });
        let started = Instant::now();
        self.pc_answered = false;
        let mut probe = ProbeRun::new();
        probe.start(probe_targets(&self.ifaces, false), self.pc_id);
        let Some(mut next_at) = self.schedule() else {
            return SearchEnd::Terminal(EngineState::GaveUp);
        };
        let mut attempt: Option<Attempt> = None;
        let mut tick = tokio::time::interval(self.timing.tick);
        loop {
            // `kick`: something changed, attempt now (or right after the one in flight).
            let mut kick = false;
            tokio::select! {
                r = maybe(&mut attempt) => {
                    attempt = None;
                    match r {
                        Ok(session) => {
                            self.streak.n = 0;
                            // `backoff.found()` only once the session carries the Mic.
                            return SearchEnd::Connected(session);
                        }
                        Err(e) => {
                            if e != ConnectError::Unreachable {
                                self.pc_answered = true;
                            }
                            if self.streak.record(e) {
                                return SearchEnd::Terminal(EngineState::Forgotten);
                            }
                            match e {
                                ConnectError::UpdatePc => {
                                    return SearchEnd::Terminal(EngineState::UpdatePc);
                                }
                                ConnectError::UpdatePhone => {
                                    return SearchEnd::Terminal(EngineState::UpdatePhone);
                                }
                                ConnectError::UpdateNeeded => {
                                    return SearchEnd::Terminal(EngineState::UpdateNeeded);
                                }
                                ConnectError::Forgotten
                                | ConnectError::SaidForgotten
                                | ConnectError::Unreachable => {}
                            }
                            match self.schedule() {
                                Some(t) => next_at = t,
                                None => return SearchEnd::Terminal(EngineState::GaveUp),
                            }
                        }
                    }
                }
                _ = tokio::time::sleep_until(next_at.into()), if attempt.is_none() => {
                    debug!(candidates = self.candidates.len(), "connection attempt");
                    attempt = Some(self.attempt(self.candidates.clone()));
                }
                Some((addr, majors)) = probe.rx.recv() => {
                    self.note_answer_from(addr.ip());
                    if self.pc.majors.is_none() {
                        self.pc.majors = Some(majors);
                    }
                    kick = add_probe_answer(&mut self.candidates, &self.ifaces, addr);
                }
                cmd = self.cmds.recv() => match cmd {
                    None | Some(Cmd::Stop) => return SearchEnd::Stop,
                    Some(Cmd::AddCandidates(addrs)) => {
                        for a in addrs {
                            kick |= self.add_candidate(a, Source::Mdns);
                        }
                    }
                    Some(Cmd::NetworkChanged(ifaces)) => {
                        self.apply_interfaces(ifaces);
                        self.rebind();
                        probe.start(probe_targets(&self.ifaces, false), self.pc_id);
                        kick = true;
                    }
                    Some(Cmd::ScreenOn) => kick = true,
                    #[cfg(test)]
                    Some(Cmd::ReplaceConnection) => {}
                },
                _ = tick.tick() => {
                    if let Some(t) = self.away_since
                        && t.elapsed() >= self.timing.capture_off
                        && self.capture_on
                    {
                        info!("the computer has been away a while: microphone off");
                        self.close_capture().await;
                    }
                    let silent = self.tether_silent_secs();
                    let show = started.elapsed() >= self.timing.diagnose_after
                        || silent.is_some_and(|s| s >= pcphonic_diagnostics::checks::CHARGE_ONLY_SILENT_SECS);
                    // A PC that was connected and went quiet is most likely just off: silence
                    // says nothing about the router then, so router isolation is not judged.
                    let answered = (!self.ever_connected).then_some(self.pc_answered);
                    let diagnostic = if show {
                        diagnose(&self.ifaces, &self.pc.addrs, answered, silent)
                    } else {
                        None
                    };
                    self.status.lock().diagnostic = diagnostic;
                }
            }
            if kick {
                self.backoff.reset();
                if attempt.is_none() {
                    match self.schedule() {
                        Some(t) => next_at = t,
                        None => return SearchEnd::Terminal(EngineState::GaveUp),
                    }
                }
            }
        }
    }

    fn on_cable(&self, s: &PhoneSession) -> bool {
        in_tether(&self.ifaces, s.remote_address().ip())
    }

    /// Publishes the path of the current session.
    fn publish_path(&self, s: &PhoneSession) {
        let mut st = self.status.lock();
        st.cable = self.on_cable(s);
        st.rtt_us = u64::try_from(s.rtt().as_micros()).unwrap_or(u64::MAX);
        st.diagnostic = None;
    }

    /// Opens the Mic on a fresh session and hands it to the send thread. `false` if the
    /// session cannot carry Mic frames or its control stream broke.
    async fn adopt(&mut self, s: &mut PhoneSession) -> bool {
        if s.max_datagram_size().unwrap_or(0) < MIN_MIC_DATAGRAM {
            warn!("the connection cannot carry a microphone frame");
            return false;
        }
        if s.open_mic(MIC_OPEN).await.is_err() {
            return false;
        }
        // The sender carries this PC's minor: a move (take_over) to another PC moves the gate.
        self.send.set_connection(Some(s.mic_sender()));
        self.pose.set_connection(Some(s.pose_sender()));
        self.pose_answered = false;
        // What this phone looks like, once per connection (only a minor-2 PC gets it). The name
        // is the one the PC already shows; it is never logged.
        if s.send_shape(&self.device_name, self.screen.0, self.screen.1)
            .await
            .is_err()
        {
            debug!("the phone's shape could not be sent");
        }
        let ip = s.remote_address().ip();
        self.note_answer_from(ip);
        self.publish_path(s);
        true
    }

    /// Moves the session to `new` (make-before-break): the send thread keeps using the old
    /// connection until the new one has the Mic. `false` (old session kept) if `new` cannot.
    async fn take_over(&mut self, s: &mut PhoneSession, mut new: PhoneSession) -> bool {
        if !self.adopt(&mut new).await {
            return false;
        }
        info!("moved to a new connection");
        drop(std::mem::replace(s, new));
        true
    }

    /// Runs one session until the PC is lost, the engine stops, or the search must end.
    async fn connected(&mut self, mut s: PhoneSession) -> SessionEnd {
        info!("connected to the computer");
        self.status.set_state(EngineState::Connecting);
        if !self.adopt(&mut s).await {
            // The search's backoff was not reset (see `search`): a PC that keeps failing here
            // is retried on the normal schedule, and the 30-minute limit still applies.
            return SessionEnd::Lost;
        }
        self.backoff.found();
        self.ever_connected = true;
        self.away_since = None;
        // `ModuleOpen` was sent: the next `Open` is the answer, not an offer.
        let mut requested = true;
        let mut tick = tokio::time::interval(self.timing.tick);
        // (deadline, last_heard at the rebind): no datagram since by then → fresh connection.
        let mut rebind_check: Option<(Instant, u64)> = None;
        let mut replacement: Option<Attempt> = None;
        let mut upgrade = ProbeRun::new();
        if !self.on_cable(&s) {
            upgrade.start(probe_targets(&self.ifaces, true), self.pc_id);
        }
        loop {
            tokio::select! {
                ev = s.next_event() => match ev {
                    PhoneEvent::MicState(ModState::Open) => {
                        if let Err(e) = self.open_capture().await {
                            warn!("cannot open the microphone: {e}");
                            return SessionEnd::Terminal(EngineState::Failed);
                        }
                        if !requested {
                            // An offer: take it.
                            if s.open_mic(MIC_OPEN).await.is_err() {
                                return SessionEnd::Lost;
                            }
                            requested = true;
                        }
                        self.status.set_state(EngineState::Streaming);
                    }
                    PhoneEvent::MicState(ModState::Busy | ModState::Closed) => {
                        requested = false;
                        self.close_capture().await;
                        self.status.set_state(EngineState::Busy);
                    }
                    PhoneEvent::MicState(ModState::Other(_)) => {
                        // A state a newer PC knows and this app does not: ignored.
                        debug!("unknown microphone state ignored");
                    }
                    PhoneEvent::MicState(ModState::Unsupported) => {
                        return SessionEnd::Terminal(EngineState::UpdateNeeded);
                    }
                    PhoneEvent::Addresses { port, addrs } => {
                        if apply_addresses(&mut self.candidates, &self.ifaces, port, &addrs) {
                            self.pc.port = port;
                            let mut st = self.status.lock();
                            st.pc_port = port;
                            st.pc_addresses = addrs.iter().map(IpAddr::to_string).collect();
                            drop(st);
                            self.pc.addrs = addrs;
                        } else {
                            debug!("addresses without a port ignored");
                        }
                    }
                    PhoneEvent::Bye(ByeReason::Forgotten) => {
                        return SessionEnd::Terminal(EngineState::Forgotten);
                    }
                    PhoneEvent::Bye(ByeReason::UpdateNeeded) => {
                        return SessionEnd::Terminal(EngineState::UpdateNeeded);
                    }
                    // The PC moves the session to our new connection (it says `Bye{Replaced}` on
                    // the old one before the new one is ready), or the old path died while a
                    // new connection is on its way: wait for it and carry on there.
                    PhoneEvent::Bye(ByeReason::Replaced) | PhoneEvent::Closed
                        if replacement.is_some() =>
                    {
                        let pending = replacement.take();
                        let new = match tokio::time::timeout(REPLACEMENT_WAIT, maybe_owned(pending)).await {
                            Ok(Ok(new)) => new,
                            _ => return SessionEnd::Lost,
                        };
                        if !self.take_over(&mut s, new).await {
                            return SessionEnd::Lost;
                        }
                        requested = true;
                        rebind_check = None;
                        if self.on_cable(&s) {
                            upgrade.stop();
                        }
                    }
                    PhoneEvent::Bye(_) | PhoneEvent::Closed => return SessionEnd::Lost,
                },
                cmd = self.cmds.recv() => match cmd {
                    None | Some(Cmd::Stop) => {
                        self.send.set_connection(None);
                        self.pose.set_connection(None);
                        self.close_capture().await;
                        s.close(ByeReason::UserStopped).await;
                        return SessionEnd::Stop;
                    }
                    Some(Cmd::AddCandidates(addrs)) => {
                        for a in addrs {
                            self.add_candidate(a, Source::Mdns);
                        }
                    }
                    Some(Cmd::NetworkChanged(ifaces)) => {
                        self.apply_interfaces(ifaces);
                        self.backoff.reset();
                        self.rebind();
                        rebind_check = Some((Instant::now() + self.timing.rebind_check, s.last_heard_us()));
                        if self.on_cable(&s) {
                            upgrade.stop();
                        } else {
                            upgrade.start(probe_targets(&self.ifaces, true), self.pc_id);
                            let cable = self.cable_candidates();
                            if replacement.is_none() && !cable.is_empty() {
                                replacement = Some(self.attempt(cable));
                            }
                        }
                    }
                    Some(Cmd::ScreenOn) => {}
                    #[cfg(test)]
                    Some(Cmd::ReplaceConnection) => {
                        if replacement.is_none() {
                            replacement = Some(self.attempt(self.candidates.clone()));
                        }
                    }
                },
                r = maybe(&mut replacement) => {
                    replacement = None;
                    if let Ok(new) = r && self.take_over(&mut s, new).await {
                        requested = true;
                        rebind_check = None;
                        if self.on_cable(&s) {
                            upgrade.stop();
                        }
                    }
                }
                Some((addr, majors)) = upgrade.rx.recv() => {
                    self.note_answer_from(addr.ip());
                    if self.pc.majors.is_none() {
                        self.pc.majors = Some(majors);
                    }
                    self.add_candidate(addr, Source::Probe);
                    let cable = self.cable_candidates();
                    if replacement.is_none() && !self.on_cable(&s) && !cable.is_empty() {
                        replacement = Some(self.attempt(cable));
                    }
                }
                _ = tick.tick() => {
                    let silence = clock::now_us().saturating_sub(s.last_heard_us());
                    if silence > u64::try_from(self.timing.pc_loss.as_micros()).unwrap_or(u64::MAX) {
                        return SessionEnd::Lost;
                    }
                    if let Some((deadline, heard)) = rebind_check
                        && Instant::now() >= deadline
                    {
                        rebind_check = None;
                        if s.last_heard_us() <= heard && replacement.is_none() {
                            debug!("nothing heard after the network change: fresh connection");
                            replacement = Some(self.attempt(self.candidates.clone()));
                        }
                    }
                    self.publish_path(&s);
                    // No motion sensor: the first time this connection's PC asks for Pose, say so.
                    if !self.pose_answered && self.pose.unsupported() && s.pose_wanted() {
                        self.pose_answered = true;
                        info!("no motion sensor: the computer shows the phone without tilt");
                        s.pose_unsupported().await;
                    }
                }
            }
        }
    }
}

/// Everything the phase-2 engine needs to start.
pub struct QuicParams {
    pub identity: Identity,
    /// Already truncated.
    pub device_name: String,
    pub pc: PcInfo,
    pub interfaces: Vec<Iface>,
    pub congestion: Congestion,
    pub timing: Timing,
    /// Samples per frame.
    pub frame_len: usize,
    /// The screen's physical size, tenths of a millimetre (0: unknown), for `PhoneShape`.
    pub screen_w: u16,
    pub screen_h: u16,
    /// Makes the motion sensors' source, on the pose thread.
    pub sensors: SensorFactory,
}

/// The running phase-2 engine: the send thread, the net thread and the pose thread.
pub struct QuicEngine {
    cmds: UnboundedSender<Cmd>,
    net: JoinHandle<()>,
    send_thread: JoinHandle<()>,
    send: Arc<SendShared>,
    pose: Arc<PoseShared>,
    pose_thread: Option<JoinHandle<()>>,
    status: Arc<Status>,
    counters: Arc<CaptureCounters>,
    info: Arc<MicInfo>,
}

fn net_err(e: &dyn std::fmt::Display) -> EngineError {
    EngineError::Network(e.to_string())
}

impl QuicEngine {
    /// Starts the send thread, the microphone control (from `make_mic`) and the net thread.
    /// The microphone opens only once the PC gives this phone the Mic.
    pub fn start(
        p: QuicParams,
        make_mic: impl FnOnce(MicWiring) -> Box<dyn MicControl>,
    ) -> Result<Self, EngineError> {
        let majors = Majors::new(SUPPORTED_MAJORS)
            .ok_or_else(|| EngineError::Network("no protocol version".into()))?;
        let send = Arc::new(SendShared::default());
        let send_thread = sendloop::spawn(Arc::clone(&send)).map_err(|e| net_err(&e))?;
        let stop_send = |send: &SendShared, h: JoinHandle<()>| {
            send.stop.store(true, Ordering::Relaxed);
            h.thread().unpark();
            let _ = h.join();
        };
        let counters = Arc::new(CaptureCounters::default());
        let info = Arc::new(MicInfo::default());
        let mic = Mic(Arc::new(Mutex::new(make_mic(MicWiring {
            send_thread: send_thread.thread().clone(),
            slot: Arc::clone(&send.slot),
            counters: Arc::clone(&counters),
            info: Arc::clone(&info),
            frame_len: p.frame_len,
        }))));
        let status = Arc::new(Status(Mutex::new(StatusInner {
            state: EngineState::Searching,
            pc_addresses: p.pc.addrs.iter().map(IpAddr::to_string).collect(),
            pc_port: p.pc.port,
            rtt_us: 0,
            cable: false,
            diagnostic: None,
        })));
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), EngineError>>(1);
        let (sv_send, sv_status) = (Arc::clone(&send), Arc::clone(&status));
        let pose = Arc::new(PoseShared::default());
        let sv_pose = Arc::clone(&pose);
        let make_sensors = p.sensors;
        let shape_name = p.device_name.clone();
        let net = thread::Builder::new()
            .name("pcphonic-net".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(net_err(&e)));
                        return;
                    }
                };
                rt.block_on(async move {
                    let opts = ClientOptions {
                        identity: p.identity,
                        device_name: p.device_name,
                        app_version: env!("CARGO_PKG_VERSION").into(),
                        congestion: p.congestion,
                        clock: Arc::new(clock::now_us),
                        majors,
                    };
                    let ep = match PhoneEndpoint::bind(opts) {
                        Ok(ep) => ep,
                        Err(e) => {
                            let _ = ready_tx.send(Err(net_err(&e)));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(()));
                    let mut candidates = CandidateSet::new();
                    for ip in &p.pc.addrs {
                        candidates.add(
                            SocketAddr::new(*ip, p.pc.port),
                            source_for(&p.interfaces, *ip, Source::LastKnown),
                        );
                    }
                    let tether = has_kind(&p.interfaces, InterfaceKind::Tether);
                    Supervisor {
                        ep: Arc::new(ep),
                        pc_id: PcId::from_fingerprint(&p.pc.fp),
                        pc: p.pc,
                        candidates,
                        ifaces: p.interfaces,
                        backoff: Backoff::new(random_u64()),
                        epoch: Instant::now(),
                        streak: ForgottenStreak {
                            n: 0,
                            limit: p.timing.forgotten_after,
                        },
                        mic,
                        capture_on: false,
                        send: sv_send,
                        pose: sv_pose,
                        device_name: shape_name,
                        screen: (p.screen_w, p.screen_h),
                        pose_answered: false,
                        status: sv_status,
                        cmds: cmd_rx,
                        timing: p.timing,
                        ever_connected: false,
                        away_since: None,
                        pc_answered: false,
                        tether_since: tether.then(Instant::now),
                        tether_answered: false,
                    }
                    .run()
                    .await;
                });
            });
        let net = match net {
            Ok(h) => h,
            Err(e) => {
                stop_send(&send, send_thread);
                return Err(net_err(&e));
            }
        };
        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = net.join();
                stop_send(&send, send_thread);
                return Err(e);
            }
            Err(_) => {
                let _ = net.join();
                stop_send(&send, send_thread);
                return Err(EngineError::Network(
                    "the network thread ended early".into(),
                ));
            }
        }
        // The pose thread is optional: without it the phone simply sends no Pose.
        let pose_thread = match sendloop::spawn_pose(Arc::clone(&pose), make_sensors) {
            Ok(h) => Some(h),
            Err(_) => {
                warn!("cannot start the motion-sensor thread; the phone sends no pose");
                None
            }
        };
        info!("engine started");
        Ok(Self {
            cmds: cmd_tx,
            net,
            send_thread,
            send,
            pose,
            pose_thread,
            status,
            counters,
            info,
        })
    }

    /// Passes a command to the net thread (ignored once it has ended).
    pub fn command(&self, cmd: Cmd) {
        let _ = self.cmds.send(cmd);
    }

    pub fn state(&self) -> EngineState {
        if self.counters.failed.load(Ordering::Relaxed) {
            EngineState::Failed
        } else {
            self.status.lock().state
        }
    }

    pub fn stats(&self) -> EngineStats {
        let st = self.status.lock().clone();
        let (event_datagrams, events_unsent) = self.event_counters();
        let state = if self.counters.failed.load(Ordering::Relaxed) {
            EngineState::Failed
        } else {
            st.state
        };
        EngineStats {
            state,
            frames_sent: self.send.frames_sent.load(Ordering::Relaxed),
            overruns: self.send.overruns.load(Ordering::Relaxed),
            exclusive_granted: self.info.exclusive_granted.load(Ordering::Relaxed),
            burst_frames: self.info.burst_frames.load(Ordering::Relaxed),
            timestamp_fallbacks: self.counters.timestamp_fallbacks.load(Ordering::Relaxed),
            pc_addresses: st.pc_addresses,
            pc_port: st.pc_port,
            diagnostic: st.diagnostic,
            rtt_us: st.rtt_us,
            cable: st.cable,
            event_datagrams,
            events_unsent,
        }
    }

    /// Queues a phone sensor event (`kind` a `pcphonic_proto::datagram::event_kind` value,
    /// `capture_time_us` on the engine clock) for the send thread: it goes out before the next
    /// Mic frame, three times, and only to a PC that takes events (minor 1 and later). `false`
    /// if too many are waiting. Low rate, never blocks for long (the UniFFI `sensor_event`).
    pub fn sensor_event(&self, kind: u8, value: i16, capture_time_us: u64) -> bool {
        // The proximity answer also goes into every Pose sample (`flags` bit 0).
        if kind == event_kind::PROXIMITY {
            self.pose.set_near(value == 1);
        }
        self.send.push_event(kind, value, capture_time_us)
    }

    /// The send thread's counters: MicEvent datagrams sent, and sensor events dropped unsent.
    pub fn event_counters(&self) -> (u64, u64) {
        (
            self.send.event_datagrams.load(Ordering::Relaxed),
            self.send.events_unsent.load(Ordering::Relaxed),
        )
    }

    /// Says goodbye to the PC (best effort), closes the microphone and joins both threads.
    pub fn shutdown(self) {
        // Sensor events queued just before the stop (a span's "end") go out first.
        if !self
            .send
            .flush_events(self.send_thread.thread(), EVENT_FLUSH_WAIT)
        {
            warn!("sensor events not flushed before the stop");
        }
        self.command(Cmd::Stop);
        if self.net.join().is_err() {
            warn!("the network thread panicked");
        }
        self.send.stop.store(true, Ordering::Relaxed);
        self.send_thread.thread().unpark();
        if self.send_thread.join().is_err() {
            warn!("the send thread panicked");
        }
        // The net thread has dropped the connection: the pose thread unregisters the sensors.
        self.pose.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.pose_thread {
            h.thread().unpark();
            if h.join().is_err() {
                warn!("the pose thread panicked");
            }
        }
        info!(
            frames_sent = self.send.frames_sent.load(Ordering::Relaxed),
            frames_discarded = self.send.frames_discarded.load(Ordering::Relaxed),
            overruns = self.send.overruns.load(Ordering::Relaxed),
            encode_failures = self.send.encode_failures.load(Ordering::Relaxed),
            send_errors = self.send.send_errors.load(Ordering::Relaxed),
            event_datagrams = self.send.event_datagrams.load(Ordering::Relaxed),
            events_unsent = self.send.events_unsent.load(Ordering::Relaxed),
            pose_sent = self.pose.samples_sent.load(Ordering::Relaxed),
            pose_unsent = self.pose.samples_unsent.load(Ordering::Relaxed),
            "engine stopped"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iface(ip: [u8; 4], prefix_len: u8, kind: InterfaceKind) -> Iface {
        Iface {
            ip: IpAddr::from(ip),
            prefix_len,
            kind,
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn two_forgotten_do_not() {
        let mut s = ForgottenStreak { n: 0, limit: 3 };
        assert!(!s.record(ConnectError::Forgotten));
        assert!(!s.record(ConnectError::Forgotten));
        // Anything else breaks the streak.
        assert!(!s.record(ConnectError::Unreachable));
        assert!(!s.record(ConnectError::Forgotten));
        assert!(!s.record(ConnectError::Forgotten));
        assert!(s.record(ConnectError::Forgotten));
    }

    #[test]
    fn the_pc_saying_forgotten_is_final_at_once() {
        let mut s = ForgottenStreak { n: 0, limit: 3 };
        assert!(s.record(ConnectError::SaidForgotten));
        let mut s = ForgottenStreak { n: 0, limit: 3 };
        assert!(!s.record(ConnectError::Forgotten));
        assert!(s.record(ConnectError::SaidForgotten));
    }

    #[test]
    fn subnets_masks_and_tether_classification() {
        assert_eq!(mask(0), 0);
        assert_eq!(mask(24), 0xFFFF_FF00);
        assert_eq!(mask(32), u32::MAX);
        assert_eq!(mask(40), u32::MAX);
        let ifs = [
            iface([192, 168, 1, 30], 24, InterfaceKind::Wifi),
            iface([192, 168, 42, 129], 24, InterfaceKind::Tether),
        ];
        assert!(in_tether(&ifs, ip("192.168.42.50")));
        assert!(!in_tether(&ifs, ip("192.168.1.20")));
        assert_eq!(
            source_for(&ifs, ip("192.168.42.50"), Source::Probe),
            Source::Cable
        );
        assert_eq!(
            source_for(&ifs, ip("192.168.1.20"), Source::Mdns),
            Source::Mdns
        );
        assert_eq!(
            probe_targets(&ifs, false),
            vec![
                SocketAddr::from(([192, 168, 1, 255], DISCOVERY_PORT)),
                SocketAddr::from(([192, 168, 42, 255], DISCOVERY_PORT)),
            ]
        );
        assert_eq!(
            probe_targets(&ifs, true),
            vec![SocketAddr::from(([192, 168, 42, 255], DISCOVERY_PORT))]
        );
    }

    #[test]
    fn addresses_replace_the_last_known_ones() {
        let ifs = [
            iface([192, 168, 1, 30], 24, InterfaceKind::Wifi),
            iface([192, 168, 42, 129], 24, InterfaceKind::Tether),
        ];
        let at = |s: &str, port| SocketAddr::new(ip(s), port);
        let mut c = CandidateSet::new();
        c.add(at("192.168.1.20", 5000), Source::LastKnown);
        c.add(at("192.168.1.77", 5000), Source::Mdns);
        assert!(apply_addresses(
            &mut c,
            &ifs,
            6000,
            &[ip("192.168.1.21"), ip("192.168.42.50")]
        ));
        // The old last-known address is gone; the one on the tethering link is a cable one.
        assert_eq!(
            c.ordered(),
            vec![
                at("192.168.42.50", 6000),
                at("192.168.1.21", 6000),
                at("192.168.1.77", 5000),
            ]
        );
    }

    #[test]
    fn addresses_with_port_zero_are_ignored() {
        let mut c = CandidateSet::new();
        c.add(SocketAddr::new(ip("192.168.1.20"), 5000), Source::LastKnown);
        let before = c.clone();
        assert!(!apply_addresses(&mut c, &[], 0, &[ip("192.168.1.21")]));
        assert_eq!(c, before);
    }

    #[test]
    fn empty_addresses_are_ignored() {
        let mut c = CandidateSet::new();
        c.add(SocketAddr::new(ip("192.168.1.20"), 5000), Source::LastKnown);
        let before = c.clone();
        assert!(!apply_addresses(&mut c, &[], 6000, &[]));
        assert_eq!(c, before);
    }

    #[test]
    fn probe_flood_is_not_news_once_the_set_is_full() {
        let mut c = CandidateSet::new();
        let at = |i: u8, p: u16| SocketAddr::new(IpAddr::from([10, 0, 0, i]), p);
        // A new host is news; the same answer again is not.
        assert!(add_probe_answer(&mut c, &[], at(1, 1)));
        assert!(!add_probe_answer(&mut c, &[], at(1, 1)));
        // The same host on another port replaces its entry: not news.
        assert!(!add_probe_answer(&mut c, &[], at(1, 2)));
        for i in 2..=16 {
            add_probe_answer(&mut c, &[], at(i, 1));
        }
        assert_eq!(c.len(), pcphonic_transport::MAX_CANDIDATES);
        for i in 17..100 {
            assert!(!add_probe_answer(&mut c, &[], at(i, 1)));
        }
    }

    #[test]
    fn diagnose_names_the_first_problem() {
        let wifi = [iface([192, 168, 1, 30], 24, InterfaceKind::Wifi)];
        let pc_same = [ip("192.168.1.20")];
        let pc_other = [ip("192.168.7.20")];
        assert_eq!(
            diagnose(&wifi, &pc_same, Some(false), None),
            Some(Diagnostic::RouterIsolation)
        );
        assert_eq!(diagnose(&wifi, &pc_same, Some(true), None), None);
        assert_eq!(
            diagnose(&wifi, &pc_other, Some(false), None),
            Some(Diagnostic::DifferentNetworks)
        );
        assert_eq!(
            diagnose(&[], &pc_same, None, None),
            Some(Diagnostic::PhoneNotOnWifi)
        );
        let cable = [iface([192, 168, 42, 129], 24, InterfaceKind::Tether)];
        assert_eq!(
            diagnose(&cable, &pc_same, Some(false), Some(12)),
            Some(Diagnostic::ChargeOnlyCable)
        );
        assert_eq!(diagnose(&cable, &pc_same, Some(false), Some(3)), None);
    }
}
