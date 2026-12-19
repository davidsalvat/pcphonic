//! The PC's QUIC server: pairing, one session per phone and Mic arbitration (spec §3.3, §4.1,
//! §4.2, §4.4, §4.8).
//!
//! One accept loop, then per connection one control task (handshake → `Hello` → pairing or
//! `Ready`) and one datagram task (Mic frames, MicEvents and ClockPongs to the [`MicSink`],
//! ClockPings out). Shared state lives in two `std` mutexes, never held across an `.await`:
//!
//! - the **registry**: the live connection of each phone (by certificate fingerprint), the Mic
//!   owner and the phones waiting for the Mic;
//! - the **Mic slot**: the sink and the one connection whose datagrams reach it.
//!
//! Lock order is registry → slot; the datagram path takes only the slot. The sink never calls
//! back into the server, so calling it with the locks held cannot deadlock.
//!
//! # Mic arbitration
//!
//! The first `ModuleOpen{Mic}` owns the Mic (`ModuleState{Mic, Open}`, `stream_started`); other
//! phones get `ModuleState{Mic, Busy}` and queue, staying connected. When the owner stops
//! (`ModuleState{Mic, Closed}` from the phone, see [`crate::client::PhoneSession::close_mic`]) or
//! leaves, the sink gets `stream_ended` and the longest-waiting phone gets `ModuleState{Mic,
//! Open}`; the Mic is reserved for it until it sends `ModuleOpen` or leaves, for at most
//! [`ServerOptions::mic_reserve_timeout`]: then it goes back to the end of the queue (`Busy`)
//! and the next waiter is offered the Mic (with none, the Mic is free and the phone is told
//! `Open` again, unreserved). A new connection
//! from the owner (wifi → cable) replaces the old one and keeps the Mic: its `ModuleOpen` with
//! the same parameters carries the stream on with no `stream_ended` in between.
//!
//! # Pose (minor 2)
//!
//! Independent of the Mic: [`Server::set_pose_wanted`] sends `PoseWanted` to every `Ready` phone
//! that negotiated Pose (`Hello.minor` ≥ 2 and `Hello.modules` bit 5), and again to each that
//! connects while it is `true`. Their PoseSamples become [`ServerEvent::PoseSample`] while it is
//! `true` (never through the Mic slot); otherwise, or from any other connection, they are counted
//! and dropped. `PhoneShape` becomes [`ServerEvent::PhoneShape`], and `ModuleState{Pose,
//! Unsupported}` becomes [`ServerEvent::PoseUnsupported`]; every Pose event names the phone
//! (`fp`). Neither the model nor a sample is ever logged.
//!
//! # Logging
//!
//! Only fixed categories are logged: never quinn error text (a close reason is chosen by the
//! peer), addresses, names, tokens or fingerprints.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use pcphonic_proto::control::{MAX_ADDRESSES, MAX_APP_VERSION, MAX_NAME};
use pcphonic_proto::datagram::{
    Datagram, KIND_MIC_EVENT, KIND_POSE_SAMPLE, PoseSample, decode, encode_clock_ping,
};
use pcphonic_proto::{
    ByeReason, ControlMsg, Hello, Majors, ModState, ModuleId, ModuleOpen, PROTO_MINOR, PairCode,
    PairingInfo, pose_allowed,
};
use quinn::{Connection, Endpoint, Incoming, VarInt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;

use crate::clock::Clock;
use crate::config::{Congestion, server_config_for, session_transport_config};
use crate::framing::ControlStream;
use crate::identity::{Identity, fingerprint};
use crate::trust::{TrustList, TrustState, TrustedPhone};
use crate::window::{PairingWindow, TokenCheck, WindowClosed, WindowTiming};
use crate::{TransportError, addr::is_private_source, socket};

/// Application close codes (QUIC `CONNECTION_CLOSE`, application space). Reasons are empty.
pub(crate) const CLOSE_NORMAL: u32 = 0;
/// The peer broke the session rules (bad first message, malformed frame, wrong state).
pub(crate) const CLOSE_PROTOCOL: u32 = 1;
/// Something on this side cannot carry the session (e.g. datagrams too small for a Mic frame).
pub(crate) const CLOSE_INTERNAL: u32 = 2;
/// The peer did not authenticate in time.
pub(crate) const CLOSE_TIMEOUT: u32 = 3;

/// Handshakes in flight at once; more are refused before any TLS work.
pub const MAX_HANDSHAKES: usize = 4;
/// Time from the end of the TLS handshake to a `Hello` (trusted phone) or a `PairRequest`
/// (phone admitted by the pairing window).
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
/// Cap on the TLS handshake itself.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a `Bye` gets to be acknowledged before the connection is closed anyway.
const BYE_FLUSH: Duration = Duration::from_millis(500);
/// How long a pairing connection stays open after the reply, for the phone to read it and close.
const PAIR_LINGER: Duration = Duration::from_secs(2);
/// Cap on `Endpoint::wait_idle` at shutdown.
const SHUTDOWN_IDLE: Duration = Duration::from_secs(1);
/// A 10 ms PCM Mic frame at 48 kHz (25-byte header + 960 bytes): the datagram size a Mic
/// session needs.
pub const MIN_MIC_DATAGRAM: usize = 985;
/// Production value of [`ServerOptions::mic_reserve_timeout`].
pub const MIC_RESERVE_TIMEOUT: Duration = Duration::from_secs(5);
/// ClockPing period for the first [`PING_FAST_FOR`] of a stream (10/s), then [`PING_SLOW`] (2/s).
const PING_FAST: Duration = Duration::from_millis(100);
const PING_SLOW: Duration = Duration::from_millis(500);
const PING_FAST_FOR: Duration = Duration::from_secs(5);
/// ClockPing period to a `Ready` phone that is not streaming (liveness only).
const PING_IDLE: Duration = Duration::from_secs(1);
/// Own pings remembered per connection (a pong older than this many seconds is useless anyway).
const OWN_PINGS_KEPT: usize = 4;
/// Tolerance on the ping period, so a tick that lands a hair early still sends.
const PING_SLACK: Duration = Duration::from_millis(20);
/// Retry delay when a rotation timer fires a hair before the window's own schedule.
const ROTATE_RETRY: Duration = Duration::from_millis(10);
/// Largest ClockPing the sink may produce.
const PING_BUF: usize = 64;
/// Modules the PC implements (`Hello` bitmask): Control, Mic and (minor ≥ 2) Pose.
const PC_MODULES: u32 =
    (1 << ModuleId::Control as u32) | (1 << ModuleId::Mic as u32) | (1 << ModuleId::Pose as u32);
/// First two bytes (`module, kind`) of the datagrams the Mic owner may send (spec §4.4).
const DG_MIC_FRAME: [u8; 2] = [ModuleId::Mic as u8, 0];
/// Minor 1: a phone sensor event (only sent by a phone to a PC that said minor ≥ 1).
const DG_MIC_EVENT: [u8; 2] = [ModuleId::Mic as u8, KIND_MIC_EVENT];
const DG_CLOCK_PONG: [u8; 2] = [ModuleId::Control as u8, 1];
/// Minor 2: a phone's orientation, from a phone that negotiated Pose.
const DG_POSE_SAMPLE: [u8; 2] = [ModuleId::Pose as u8, KIND_POSE_SAMPLE];

/// Where the PC's Mic audio and clock samples go (the desktop's `NetSide`).
///
/// Called from the server's tokio tasks with an internal lock held: every method must return
/// quickly and never block or call back into the [`Server`].
pub trait MicSink: Send + 'static {
    /// A phone started streaming with these parameters.
    fn stream_started(&mut self, open: &ModuleOpen);
    /// A Mic frame, a MicEvent or a ClockPong from the streaming phone, stamped (local clock,
    /// µs) right after it was read from the connection.
    fn on_datagram(&mut self, dg: &[u8], arrival_us: u64);
    /// Writes a ClockPing for `now_us` into `out` and returns its length (0 = none). Called 10
    /// times a second for the first 5 s of a stream, then twice a second.
    fn make_clock_ping(&mut self, now_us: u64, out: &mut [u8]) -> usize;
    /// The stream ended (the phone stopped or left). Not called when a phone's connection is
    /// replaced by a newer one that carries the stream on.
    fn stream_ended(&mut self);
}

/// Settings of a [`Server`].
pub struct ServerOptions {
    pub identity: Identity,
    pub trust: Arc<TrustState>,
    /// Preferred port ([`pcphonic_proto::QUIC_PORT`]); any free port is used when it cannot be bound.
    pub port: u16,
    /// Shown on the phone; never logged.
    pub pc_name: String,
    pub app_version: String,
    pub congestion: Congestion,
    pub clock: Clock,
    /// [`pcphonic_proto::SUPPORTED_MAJORS`] in production.
    pub majors: Majors,
    /// [`WindowTiming::DEFAULT`] in production.
    pub window_timing: WindowTiming,
    /// How long a phone offered the freed Mic has to send `ModuleOpen` before the offer passes
    /// on ([`MIC_RESERVE_TIMEOUT`] in production).
    pub mic_reserve_timeout: Duration,
}

/// What happened, for the desktop console and stores.
#[derive(Clone, PartialEq, Eq)]
pub enum ServerEvent {
    /// A pairing window opened or its token rotated: show this QR.
    PairingCode(PairingInfo),
    /// The pairing window closed by itself.
    PairingClosed(WindowClosed),
    /// A phone was paired and added to the trust list (save it).
    Paired(TrustedPhone),
    /// A trusted phone connected (not repeated when a phone's connection is replaced).
    Connected {
        fp: [u8; 32],
        name: String,
    },
    /// A trusted phone's last connection ended.
    Disconnected {
        fp: [u8; 32],
        name: String,
    },
    MicStarted {
        fp: [u8; 32],
    },
    MicStopped {
        fp: [u8; 32],
    },
    /// A Pose sample from a `Ready` phone that negotiated Pose (minor ≥ 2, `Hello.modules` bit
    /// 5), about 30 a second while [`Server::set_pose_wanted`] is `true`. Keep only the latest
    /// (of the phone that matters, e.g. the Mic owner).
    PoseSample {
        fp: [u8; 32],
        sample: PoseSample,
    },
    /// What a phone looks like (`PhoneShape`, minor ≥ 2, once per connection). `model` is
    /// personal data: never log it.
    PhoneShape {
        fp: [u8; 32],
        model: String,
        /// Tenths of a millimetre; 0 = unknown.
        screen_w: u16,
        screen_h: u16,
    },
    /// The phone has no usable motion sensor (`ModuleState{Pose, Unsupported}`): show it without
    /// live tilt.
    PoseUnsupported {
        fp: [u8; 32],
    },
}

/// `Debug` hides fingerprints, names, tokens and addresses.
impl fmt::Debug for ServerEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PairingCode(i) => f.debug_tuple("PairingCode").field(i).finish(),
            Self::PairingClosed(w) => f.debug_tuple("PairingClosed").field(w).finish(),
            Self::Paired(p) => f.debug_tuple("Paired").field(p).finish(),
            Self::Connected { .. } => f.write_str("Connected"),
            Self::Disconnected { .. } => f.write_str("Disconnected"),
            Self::MicStarted { .. } => f.write_str("MicStarted"),
            Self::MicStopped { .. } => f.write_str("MicStopped"),
            Self::PoseSample { sample, .. } => f
                .debug_struct("PoseSample")
                .field("sample", sample)
                .finish_non_exhaustive(),
            Self::PoseUnsupported { .. } => f.write_str("PoseUnsupported"),
            Self::PhoneShape {
                screen_w, screen_h, ..
            } => f
                .debug_struct("PhoneShape")
                .field("screen_w", screen_w)
                .field("screen_h", screen_h)
                .finish_non_exhaustive(),
        }
    }
}

/// The PC's QUIC server. Dropping it closes every connection abruptly; prefer [`shutdown`].
///
/// [`shutdown`]: Server::shutdown
pub struct Server {
    endpoint: Endpoint,
    shared: Arc<Shared>,
    accept: JoinHandle<()>,
}

/// A message for a connection's control task.
enum Out {
    Msg(ControlMsg),
    /// Send `Bye`, let it be acknowledged, close.
    Bye(ByeReason),
}

struct Phone {
    id: u64,
    conn: Connection,
    tx: UnboundedSender<Out>,
    /// The phone negotiated Pose (minor ≥ 2 and `Hello.modules` bit 5): it may get `PoseWanted`.
    pose: bool,
}

/// What one connection's datagram task needs to know about its control side.
#[derive(Default)]
struct ConnFlags {
    /// The phone is `Ready` (trusted and registered).
    ready: AtomicBool,
    /// The phone negotiated Pose: its PoseSamples are accepted.
    pose: AtomicBool,
}

struct Owner {
    fp: [u8; 32],
    /// `None` while the Mic is only reserved (the phone was told `Open` but has not sent
    /// `ModuleOpen` yet).
    open: Option<ModuleOpen>,
    /// Which offer this is (matched by the deadline task); 0 when not from an offer.
    reservation: u64,
}

#[derive(Default)]
struct Registry {
    phones: HashMap<[u8; 32], Phone>,
    owner: Option<Owner>,
    waiting: VecDeque<[u8; 32]>,
    addrs: Vec<IpAddr>,
    next_reservation: u64,
}

struct MicSlot {
    sink: Box<dyn MicSink>,
    /// The connection whose Mic datagrams reach the sink.
    conn: Option<u64>,
    /// When the current stream started (sets the ClockPing rate).
    started_at: Option<Instant>,
}

#[derive(Default)]
struct Pairing {
    addrs: Vec<IpAddr>,
    rotation: Option<JoinHandle<()>>,
}

struct Shared {
    trust: Arc<TrustState>,
    pc_fp: [u8; 32],
    pc_name: String,
    app_version: String,
    clock: Clock,
    majors: Majors,
    timing: WindowTiming,
    reserve_timeout: Duration,
    port: u16,
    events: UnboundedSender<ServerEvent>,
    reg: Mutex<Registry>,
    mic: Mutex<MicSlot>,
    pairing: Mutex<Pairing>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    dropped: AtomicU64,
    next_id: AtomicU64,
    /// Last value given to [`Server::set_pose_wanted`]: sent to each Pose phone that connects
    /// while it is `true`, and Pose samples are accepted only while it is. Written and read for
    /// connecting phones under the registry lock (so a phone hears every change in order); the
    /// datagram path reads it without the lock.
    pose_wanted: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn close(conn: &Connection, code: u32) {
    conn.close(VarInt::from_u32(code), b"");
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `s` cut to at most `max` bytes on a character boundary.
pub(crate) fn truncate(s: &str, max: usize) -> String {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

impl Server {
    /// Binds `opts.port` (any free port if that fails for any reason) and starts accepting.
    /// Must be called inside a tokio runtime.
    pub fn start(
        opts: ServerOptions,
        sink: Box<dyn MicSink>,
    ) -> Result<(Self, UnboundedReceiver<ServerEvent>), TransportError> {
        let mut config = server_config_for(
            &opts.identity,
            Arc::clone(&opts.trust),
            opts.congestion,
            opts.majors.as_slice(),
        )?;
        config.transport_config(Arc::new(session_transport_config(opts.congestion, true)));
        // A taken port (AddrInUse) or a reserved one (PermissionDenied on Windows): any port.
        let socket = socket::bind_udp(opts.port).or_else(|_| socket::bind_udp(0))?;
        let endpoint = socket::make_endpoint(socket, Some(config))?;
        let port = endpoint.local_addr()?.port();
        let (events, rx) = unbounded_channel();
        let shared = Arc::new(Shared {
            trust: opts.trust,
            pc_fp: opts.identity.fingerprint(),
            pc_name: truncate(&opts.pc_name, MAX_NAME),
            app_version: truncate(&opts.app_version, MAX_APP_VERSION),
            clock: opts.clock,
            majors: opts.majors,
            timing: opts.window_timing,
            reserve_timeout: opts.mic_reserve_timeout,
            port,
            events,
            reg: Mutex::new(Registry::default()),
            mic: Mutex::new(MicSlot {
                sink,
                conn: None,
                started_at: None,
            }),
            pairing: Mutex::new(Pairing::default()),
            tasks: Mutex::new(Vec::new()),
            dropped: AtomicU64::new(0),
            next_id: AtomicU64::new(1),
            pose_wanted: AtomicBool::new(false),
        });
        let accept = tokio::spawn(accept_loop(Arc::clone(&shared), endpoint.clone()));
        Ok((
            Self {
                endpoint,
                shared,
                accept,
            },
            rx,
        ))
    }

    /// The UDP port actually bound (advertise this one).
    pub fn local_port(&self) -> u16 {
        self.shared.port
    }

    /// Opens a pairing window (replacing any open one) and returns its QR content; the same is
    /// sent as [`ServerEvent::PairingCode`] now and on every token rotation. `addrs` go in the
    /// QR as given.
    pub fn open_pairing(&self, addrs: Vec<IpAddr>) -> PairingInfo {
        let sh = &self.shared;
        let mut pairing = lock(&sh.pairing);
        if let Some(old) = pairing.rotation.take() {
            old.abort();
        }
        pairing.addrs = addrs;
        let token = sh.trust.with_window(|w| {
            let win = PairingWindow::open(Instant::now(), sh.timing);
            let token = win.token();
            *w = Some(win);
            token
        });
        let info = sh.pairing_info(&pairing.addrs, token);
        let _ = sh.events.send(ServerEvent::PairingCode(info.clone()));
        pairing.rotation = Some(tokio::spawn(rotation_loop(Arc::clone(sh))));
        info
    }

    /// Closes the pairing window (if any) and wipes its tokens.
    pub fn close_pairing(&self) {
        let mut pairing = lock(&self.shared.pairing);
        if let Some(old) = pairing.rotation.take() {
            old.abort();
        }
        self.shared.trust.with_window(|w| *w = None);
    }

    /// Replaces the trust list; connected phones no longer in it get `Bye{Forgotten}` and are
    /// closed.
    pub fn reload_trust(&self, list: TrustList) {
        // List first, registry second; `ready` checks trust under the registry lock, so a phone
        // registering concurrently is either seen here or refused there.
        self.shared.trust.replace_list(list);
        self.shared.evict_untrusted();
    }

    /// Replaces the trust list with `f(current list)`, computed under the trust lock, so a
    /// phone paired meanwhile is part of what `f` sees and cannot be dropped by a stale copy.
    /// Then, as [`reload_trust`](Self::reload_trust), connected phones no longer trusted get
    /// `Bye{Forgotten}`. `f` must be quick and must not call back into the server.
    pub fn reload_trust_with(&self, f: impl FnOnce(&TrustList) -> TrustList) {
        self.shared.trust.with_list(|l| *l = f(l));
        self.shared.evict_untrusted();
    }

    /// The PC's current addresses, sent as `Addresses` to every connected phone now and to
    /// each phone that connects later (at most 8 are sent).
    pub fn set_addresses(&self, mut addrs: Vec<IpAddr>) {
        addrs.truncate(MAX_ADDRESSES);
        let mut reg = lock(&self.shared.reg);
        reg.addrs = addrs;
        for phone in reg.phones.values() {
            let _ = phone.tx.send(Out::Msg(ControlMsg::Addresses {
                port: self.shared.port,
                addrs: reg.addrs.clone(),
            }));
        }
    }

    /// Whether the PC wants the phones' Pose (the window is visible). Sent as `PoseWanted` to
    /// every connected phone that negotiated Pose (minor ≥ 2 and `Hello.modules` bit 5), only
    /// when the value changes; remembered, and sent again to each such phone that connects while
    /// it is `true`. Older phones never receive it. While it is `false`, arriving Pose samples are
    /// dropped (counted in [`Server::dropped_datagrams`]).
    pub fn set_pose_wanted(&self, on: bool) {
        let reg = lock(&self.shared.reg);
        if self.shared.pose_wanted.swap(on, Ordering::Relaxed) == on {
            return;
        }
        for phone in reg.phones.values().filter(|p| p.pose) {
            let _ = phone.tx.send(Out::Msg(ControlMsg::PoseWanted { on }));
        }
    }

    /// QUIC's round-trip estimate on the Mic owner's connection (for the Advanced/CSV view).
    pub fn mic_rtt(&self) -> Option<Duration> {
        let reg = lock(&self.shared.reg);
        let owner = reg.owner.as_ref().filter(|o| o.open.is_some())?;
        reg.phones.get(&owner.fp).map(|p| p.conn.rtt())
    }

    /// The PC's own address that the Mic owner's current connection arrived on (which
    /// interface the phone uses: wifi or the USB cable). An IPv4 peer on the dual-stack socket
    /// gives the IPv4 address, not its IPv6-mapped form. `None` without a streaming phone, or
    /// when the platform does not say. Personal data: never log it.
    pub fn mic_local_ip(&self) -> Option<IpAddr> {
        let reg = lock(&self.shared.reg);
        let owner = reg.owner.as_ref().filter(|o| o.open.is_some())?;
        let ip = reg.phones.get(&owner.fp)?.conn.local_ip()?;
        Some(ip.to_canonical())
    }

    /// Datagrams dropped: before `Ready`, unknown or unopened modules, not from the Mic owner, or
    /// Pose samples not negotiated or not wanted. Pongs to the PC's own liveness pings are not
    /// counted.
    pub fn dropped_datagrams(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// Sends `Bye{PcStopping}` to every phone, closes, and waits (at most 1 s) for the
    /// endpoint to go idle.
    pub async fn shutdown(self) {
        let sh = &self.shared;
        self.accept.abort();
        if let Some(r) = lock(&sh.pairing).rotation.take() {
            r.abort();
        }
        let conns: Vec<Connection> = {
            let reg = lock(&sh.reg);
            reg.phones
                .values()
                .map(|p| {
                    let _ = p.tx.send(Out::Bye(ByeReason::PcStopping));
                    p.conn.clone()
                })
                .collect()
        };
        // Each control task flushes its Bye (≤ BYE_FLUSH) and closes.
        let _ = tokio::time::timeout(BYE_FLUSH + Duration::from_millis(100), async {
            for c in &conns {
                c.closed().await;
            }
        })
        .await;
        self.endpoint.close(VarInt::from_u32(CLOSE_NORMAL), b"");
        let _ = tokio::time::timeout(SHUTDOWN_IDLE, self.endpoint.wait_idle()).await;
        // Let the connection tasks finish their cleanup (stream_ended, events).
        let tasks = std::mem::take(&mut *lock(&sh.tasks));
        let _ = tokio::time::timeout(Duration::from_millis(500), async {
            for t in tasks {
                let _ = t.await;
            }
        })
        .await;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accept.abort();
        if let Some(r) = lock(&self.shared.pairing).rotation.take() {
            r.abort();
        }
        self.endpoint.close(VarInt::from_u32(CLOSE_NORMAL), b"");
    }
}

impl Shared {
    fn pairing_info(&self, addrs: &[IpAddr], token: [u8; 16]) -> PairingInfo {
        PairingInfo {
            cert_fingerprint: self.pc_fp,
            token,
            port: self.port,
            addrs: addrs.to_vec(),
            majors: Some(self.majors),
        }
    }

    fn hello(&self) -> ControlMsg {
        ControlMsg::Hello(Hello {
            minor: PROTO_MINOR,
            app_version: self.app_version.clone(),
            name: self.pc_name.clone(),
            modules: PC_MODULES,
        })
    }

    fn addresses(&self) -> ControlMsg {
        ControlMsg::Addresses {
            port: self.port,
            addrs: lock(&self.reg).addrs.clone(),
        }
    }

    fn emit(&self, e: ServerEvent) {
        let _ = self.events.send(e);
    }

    fn track(&self, task: JoinHandle<()>) {
        let mut tasks = lock(&self.tasks);
        tasks.retain(|t| !t.is_finished());
        tasks.push(task);
    }

    /// Checks a pairing token; on success the phone is trusted. Emits the pairing events.
    fn check_token(&self, token: &[u8; 16], fp: [u8; 32], name: &str) -> PairCode {
        let (check, closed) = self.trust.with_window(|w| match w {
            Some(w) => (w.check(token, Instant::now()), w.closed_reason()),
            None => (TokenCheck::Closed, None),
        });
        match check {
            TokenCheck::Ok => {
                let now = unix_now();
                let phone = TrustedPhone {
                    fp,
                    name: name.to_owned(),
                    paired_at: now,
                    last_seen: now,
                };
                self.trust.with_list(|l| l.add(phone.clone()));
                // A full list forgets its least recently seen phone: close it if connected.
                self.evict_untrusted();
                self.emit(ServerEvent::Paired(phone));
                self.emit(ServerEvent::PairingClosed(WindowClosed::Paired));
                PairCode::Ok
            }
            TokenCheck::Expired | TokenCheck::Wrong => {
                if closed == Some(WindowClosed::TooManyFailures) {
                    self.emit(ServerEvent::PairingClosed(WindowClosed::TooManyFailures));
                }
                if check == TokenCheck::Expired {
                    PairCode::Expired
                } else {
                    PairCode::WrongOrUsed
                }
            }
            TokenCheck::Closed => PairCode::WindowClosed,
        }
    }

    /// The Mic owner `fp` stopped or left: end its stream and offer the Mic to the next phone.
    /// A phone that was only waiting leaves the queue.
    fn release_mic(self: &Arc<Self>, reg: &mut Registry, fp: [u8; 32]) {
        if !reg.owner.as_ref().is_some_and(|o| o.fp == fp) {
            reg.waiting.retain(|w| *w != fp);
            return;
        }
        if let Some(Owner { open: Some(_), .. }) = reg.owner.take() {
            let mut slot = lock(&self.mic);
            slot.sink.stream_ended();
            slot.conn = None;
            slot.started_at = None;
            drop(slot);
            self.emit(ServerEvent::MicStopped { fp });
        }
        self.offer_next(reg);
    }

    /// Offers the free Mic to the longest-waiting connected phone: `ModuleState{Mic, Open}`,
    /// and the Mic is reserved for it for [`ServerOptions::mic_reserve_timeout`].
    fn offer_next(self: &Arc<Self>, reg: &mut Registry) {
        while let Some(next) = reg.waiting.pop_front() {
            let Some(p) = reg.phones.get(&next) else {
                continue;
            };
            reg.next_reservation += 1;
            let reservation = reg.next_reservation;
            reg.owner = Some(Owner {
                fp: next,
                open: None,
                reservation,
            });
            let _ = p.tx.send(Out::Msg(mic_state(ModState::Open)));
            tokio::spawn(expire_reservation(Arc::clone(self), next, reservation));
            return;
        }
    }

    /// `ModuleOpen{Mic}` from connection `id` of phone `fp`: `Open` (now streaming) or `Busy`.
    /// `None` if `id` is no longer the phone's current connection (it is being replaced).
    fn open_mic(&self, fp: [u8; 32], id: u64, open: ModuleOpen) -> Option<ModState> {
        let mut reg = lock(&self.reg);
        let reg = &mut *reg;
        if !reg.phones.get(&fp).is_some_and(|p| p.id == id) {
            return None;
        }
        let previous = match &mut reg.owner {
            None => {
                reg.owner = Some(Owner {
                    fp,
                    open: Some(open),
                    reservation: 0,
                });
                None
            }
            Some(o) if o.fp == fp => o.open.replace(open),
            Some(_) => {
                if !reg.waiting.contains(&fp) {
                    reg.waiting.push_back(fp);
                }
                return Some(ModState::Busy);
            }
        };
        reg.waiting.retain(|w| *w != fp);
        let mut slot = lock(&self.mic);
        match previous {
            // The same stream carries on (a replacement connection, or a repeated open).
            Some(p) if p == open => {}
            Some(_) => {
                slot.sink.stream_ended();
                slot.sink.stream_started(&open);
                slot.started_at = Some(Instant::now());
                self.emit(ServerEvent::MicStopped { fp });
                self.emit(ServerEvent::MicStarted { fp });
            }
            None => {
                slot.sink.stream_started(&open);
                slot.started_at = Some(Instant::now());
                self.emit(ServerEvent::MicStarted { fp });
            }
        }
        slot.conn = Some(id);
        Some(ModState::Open)
    }

    /// Sends `Bye{Forgotten}` to every connected phone no longer in the trust list.
    fn evict_untrusted(&self) {
        let reg = lock(&self.reg);
        for (fp, phone) in &reg.phones {
            if !self.trust.is_trusted(fp) {
                let _ = phone.tx.send(Out::Bye(ByeReason::Forgotten));
            }
        }
    }
}

fn mic_state(state: ModState) -> ControlMsg {
    ControlMsg::ModuleState {
        module: ModuleId::Mic as u8,
        state,
    }
}

/// Ends reservation `reservation` of phone `fp` if it is still unused after the deadline: the
/// next waiter is offered the Mic and the phone goes back to the end of the queue (`Busy`,
/// still connected). With no other waiter the Mic is free: the phone is told `Open` again,
/// without a reservation (whoever sends `ModuleOpen` first gets it), and is offered nothing more.
async fn expire_reservation(sh: Arc<Shared>, fp: [u8; 32], reservation: u64) {
    tokio::time::sleep(sh.reserve_timeout).await;
    let mut reg = lock(&sh.reg);
    let reg = &mut *reg;
    let unused = reg
        .owner
        .as_ref()
        .is_some_and(|o| o.fp == fp && o.open.is_none() && o.reservation == reservation);
    if !unused {
        return;
    }
    reg.owner = None;
    sh.offer_next(reg);
    let Some(p) = reg.phones.get(&fp) else {
        return;
    };
    if reg.owner.is_some() {
        reg.waiting.push_back(fp);
        let _ = p.tx.send(Out::Msg(mic_state(ModState::Busy)));
    } else {
        let _ = p.tx.send(Out::Msg(mic_state(ModState::Open)));
    }
}

async fn accept_loop(sh: Arc<Shared>, endpoint: Endpoint) {
    let handshakes = Arc::new(Semaphore::new(MAX_HANDSHAKES));
    while let Some(incoming) = endpoint.accept().await {
        if !is_private_source(incoming.remote_address().ip()) {
            tracing::debug!("connection refused: source address not on a home network");
            incoming.refuse();
            continue;
        }
        let Ok(permit) = Arc::clone(&handshakes).try_acquire_owned() else {
            tracing::debug!("connection refused: too many handshakes in flight");
            incoming.refuse();
            continue;
        };
        let task = tokio::spawn(serve(Arc::clone(&sh), incoming, permit));
        sh.track(task);
    }
}

/// The SHA-256 of the certificate the peer authenticated with.
fn peer_fp(conn: &Connection) -> Option<[u8; 32]> {
    let certs = conn
        .peer_identity()?
        .downcast::<Vec<rustls::pki_types::CertificateDer<'static>>>()
        .ok()?;
    certs.first().map(|c| fingerprint(c))
}

async fn serve(sh: Arc<Shared>, incoming: Incoming, permit: OwnedSemaphorePermit) {
    let Ok(connecting) = incoming.accept() else {
        return;
    };
    let conn = match tokio::time::timeout(HANDSHAKE_TIMEOUT, connecting).await {
        Ok(Ok(conn)) => conn,
        _ => {
            tracing::debug!("handshake failed");
            return;
        }
    };
    drop(permit);
    let Some(fp) = peer_fp(&conn) else {
        close(&conn, CLOSE_PROTOCOL);
        return;
    };
    let id = sh.next_id.fetch_add(1, Ordering::Relaxed);
    let flags = Arc::new(ConnFlags::default());
    let datagrams = tokio::spawn(datagram_loop(
        Arc::clone(&sh),
        conn.clone(),
        id,
        fp,
        Arc::clone(&flags),
    ));
    control(&sh, &conn, fp, id, &flags).await;
    // Idempotent: a no-op if the connection is already closed.
    close(&conn, CLOSE_NORMAL);
    let _ = datagrams.await;
}

/// Handshake done: authenticate (`Hello`, then pairing or `Ready`) and run the session.
async fn control(sh: &Arc<Shared>, conn: &Connection, fp: [u8; 32], id: u64, flags: &ConnFlags) {
    let deadline = tokio::time::Instant::now() + AUTH_TIMEOUT;
    let (send, recv) = match tokio::time::timeout_at(deadline, conn.accept_bi()).await {
        Ok(Ok(s)) => s,
        Ok(Err(_)) => return,
        Err(_) => {
            close(conn, CLOSE_TIMEOUT);
            return;
        }
    };
    let mut ctl = ControlStream::new(send, recv);
    let hello = match tokio::time::timeout_at(deadline, ctl.recv()).await {
        Ok(Ok(Some(ControlMsg::Hello(h)))) => h,
        Ok(Ok(None)) => return,
        Err(_) => {
            close(conn, CLOSE_TIMEOUT);
            return;
        }
        Ok(_) => {
            tracing::debug!("session closed: first message was not a valid Hello");
            close(conn, CLOSE_PROTOCOL);
            return;
        }
    };
    if sh.trust.is_trusted(&fp) {
        let pose = pose_allowed(PROTO_MINOR, hello.minor)
            && hello.modules & (1 << ModuleId::Pose as u32) != 0;
        flags.pose.store(pose, Ordering::Relaxed);
        ready(sh, conn, ctl, fp, id, hello.name, flags).await;
    } else if sh.trust.window_open() {
        unauthenticated(sh, conn, ctl, fp, hello.name, deadline).await;
    } else {
        // Forgotten after its TLS handshake (no window to pair through any more).
        bye(conn, &mut ctl, ByeReason::Forgotten).await;
    }
}

/// A phone admitted only because a pairing window is open: one `PairRequest`, one answer.
async fn unauthenticated(
    sh: &Arc<Shared>,
    conn: &Connection,
    mut ctl: ControlStream,
    fp: [u8; 32],
    name: String,
    deadline: tokio::time::Instant,
) {
    let token = match tokio::time::timeout_at(deadline, ctl.recv()).await {
        Ok(Ok(Some(ControlMsg::PairRequest { token }))) => token,
        Ok(Ok(None)) => return,
        Err(_) => {
            tracing::debug!("pairing connection closed: no pairing request in time");
            close(conn, CLOSE_TIMEOUT);
            return;
        }
        Ok(_) => {
            close(conn, CLOSE_PROTOCOL);
            return;
        }
    };
    let code = sh.check_token(&token, fp, &name);
    if send_pair_result(sh, &mut ctl, code).await.is_err() {
        return;
    }
    let _ = ctl.finish();
    // The phone closes once it has read the answer (spec §3.3).
    let _ = tokio::time::timeout(PAIR_LINGER, conn.closed()).await;
}

async fn send_pair_result(
    sh: &Shared,
    ctl: &mut ControlStream,
    code: PairCode,
) -> Result<(), TransportError> {
    let ok = code == PairCode::Ok;
    ctl.send(&ControlMsg::PairResult {
        code,
        pc_name: ok.then(|| sh.pc_name.clone()),
    })
    .await?;
    if ok {
        ctl.send(&sh.hello()).await?;
        ctl.send(&sh.addresses()).await?;
    }
    Ok(())
}

/// A trusted phone's session.
async fn ready(
    sh: &Arc<Shared>,
    conn: &Connection,
    mut ctl: ControlStream,
    fp: [u8; 32],
    id: u64,
    name: String,
    flags: &ConnFlags,
) {
    let (tx, mut rx) = unbounded_channel();
    let first = {
        let mut reg = lock(&sh.reg);
        // Re-checked under the registry lock: `reload_trust` replaces the list before it scans
        // the registry, so a phone forgotten meanwhile is caught either here or by that scan.
        if !sh.trust.is_trusted(&fp) {
            None
        } else {
            let pose = flags.pose.load(Ordering::Relaxed);
            // Queued under the lock that `set_pose_wanted` takes, so the phone hears every later
            // change after this one (the queue is sent after the PC's `Hello`).
            if pose && sh.pose_wanted.load(Ordering::Relaxed) {
                let _ = tx.send(Out::Msg(ControlMsg::PoseWanted { on: true }));
            }
            let old = reg.phones.insert(
                fp,
                Phone {
                    id,
                    conn: conn.clone(),
                    tx,
                    pose,
                },
            );
            Some(match old {
                Some(old) => {
                    let _ = old.tx.send(Out::Bye(ByeReason::Replaced));
                    false
                }
                None => true,
            })
        }
    };
    let Some(first) = first else {
        bye(conn, &mut ctl, ByeReason::Forgotten).await;
        return;
    };
    flags.ready.store(true, Ordering::Relaxed);
    if first {
        sh.emit(ServerEvent::Connected {
            fp,
            name: name.clone(),
        });
    }
    sh.trust.with_list(|l| l.touch(&fp, unix_now()));

    if ctl.send(&sh.hello()).await.is_ok() && ctl.send(&sh.addresses()).await.is_ok() {
        session_loop(sh, conn, &mut ctl, &mut rx, fp, id, &name).await;
    }

    let mut reg = lock(&sh.reg);
    if reg.phones.get(&fp).is_some_and(|p| p.id == id) {
        reg.phones.remove(&fp);
        sh.release_mic(&mut reg, fp);
        drop(reg);
        sh.emit(ServerEvent::Disconnected { fp, name });
    }
}

async fn session_loop(
    sh: &Arc<Shared>,
    conn: &Connection,
    ctl: &mut ControlStream,
    rx: &mut UnboundedReceiver<Out>,
    fp: [u8; 32],
    id: u64,
    name: &str,
) {
    loop {
        // Both branches are cancel-safe; sends happen outside the `select!`.
        let out = tokio::select! {
            msg = ctl.recv() => match msg {
                Ok(Some(msg)) => match handle(sh, conn, fp, id, name, msg) {
                    Step::Reply(m) => Out::Msg(m),
                    Step::Continue => continue,
                    Step::Stop => return,
                },
                Ok(None) => return,
                Err(_) => {
                    tracing::debug!("session closed: malformed control message");
                    close(conn, CLOSE_PROTOCOL);
                    return;
                }
            },
            out = rx.recv() => match out {
                Some(out) => out,
                None => return,
            },
            _ = conn.closed() => return,
        };
        match out {
            Out::Msg(m) => {
                if ctl.send(&m).await.is_err() {
                    return;
                }
            }
            Out::Bye(reason) => {
                bye(conn, ctl, reason).await;
                return;
            }
        }
    }
}

/// Sends `Bye`, waits (bounded) for it to be acknowledged, then closes.
pub(crate) async fn bye(conn: &Connection, ctl: &mut ControlStream, reason: ByeReason) {
    let _ = tokio::time::timeout(BYE_FLUSH, async {
        if ctl.send(&ControlMsg::Bye(reason)).await.is_ok() && ctl.finish().is_ok() {
            let _ = ctl.stopped().await;
        }
    })
    .await;
    close(conn, CLOSE_NORMAL);
}

enum Step {
    Reply(ControlMsg),
    Continue,
    Stop,
}

/// One message from a `Ready` phone.
fn handle(
    sh: &Arc<Shared>,
    conn: &Connection,
    fp: [u8; 32],
    id: u64,
    name: &str,
    msg: ControlMsg,
) -> Step {
    match msg {
        ControlMsg::ModuleOpen(open) if open.module == ModuleId::Mic as u8 => {
            if conn.max_datagram_size().unwrap_or(0) < MIN_MIC_DATAGRAM {
                tracing::warn!("session closed: the connection cannot carry a Mic frame");
                close(conn, CLOSE_INTERNAL);
                return Step::Stop;
            }
            // A connection being replaced no longer speaks for the phone: ignored.
            let Some(state) = sh.open_mic(fp, id, open) else {
                return Step::Continue;
            };
            Step::Reply(ControlMsg::ModuleState {
                module: open.module,
                state,
            })
        }
        ControlMsg::ModuleOpen(open) => Step::Reply(ControlMsg::ModuleState {
            module: open.module,
            state: ModState::Unsupported,
        }),
        ControlMsg::ModuleState {
            module,
            state: ModState::Closed,
        } if module == ModuleId::Mic as u8 => {
            let mut reg = lock(&sh.reg);
            // Only the phone's current connection speaks for it.
            if reg.phones.get(&fp).is_some_and(|p| p.id == id) {
                sh.release_mic(&mut reg, fp);
            }
            Step::Continue
        }
        // A trusted phone re-pairing (it lost its record of this PC and scanned again). Its
        // pairing connection replaced any live session of the same phone, so a phone that
        // rescans while streaming ends that stream (accepted for phase 2). Wrong tokens count
        // against the window like any other.
        ControlMsg::PairRequest { token } => {
            let code = sh.check_token(&token, fp, name);
            Step::Reply(ControlMsg::PairResult {
                code,
                pc_name: (code == PairCode::Ok).then(|| sh.pc_name.clone()),
            })
        }
        ControlMsg::PhoneShape {
            model,
            screen_w,
            screen_h,
        } => {
            sh.emit(ServerEvent::PhoneShape {
                fp,
                model,
                screen_w,
                screen_h,
            });
            Step::Continue
        }
        ControlMsg::ModuleState {
            module,
            state: ModState::Unsupported,
        } if module == ModuleId::Pose as u8 => {
            sh.emit(ServerEvent::PoseUnsupported { fp });
            Step::Continue
        }
        ControlMsg::Bye(_) => Step::Stop,
        // Anything else (a repeated Hello, PC-only messages) is ignored.
        _ => Step::Continue,
    }
}

/// Reads datagrams (Mic frames and ClockPongs of the streaming connection go to the sink, Pose
/// samples become events, the rest is counted and dropped) and sends ClockPings: the sink's
/// while this connection streams, the server's own at 1/s while it is `Ready` but not
/// streaming, so a waiting or idle phone keeps hearing the PC (its 3 s loss rule, spec §4.7).
/// Pongs to the server's own pings are expected traffic: discarded, and not counted as dropped.
async fn datagram_loop(
    sh: Arc<Shared>,
    conn: Connection,
    id: u64,
    fp: [u8; 32],
    flags: Arc<ConnFlags>,
) {
    let mut tick = tokio::time::interval(PING_FAST);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut pinger = Pinger::default();
    let mut buf = [0u8; PING_BUF];
    loop {
        tokio::select! {
            dg = conn.read_datagram() => {
                let Ok(dg) = dg else { return };
                let arrival = (sh.clock)();
                if !pinger.is_own_pong(&dg) && !deliver(&sh, id, fp, &flags, &dg, arrival) {
                    sh.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            _ = tick.tick() => {
                let ready = flags.ready.load(Ordering::Relaxed);
                let n = pinger.make(&sh, id, ready, &mut buf);
                if let Some(ping) = buf.get(..n).filter(|p| !p.is_empty()) {
                    let _ = conn.send_datagram(Bytes::copy_from_slice(ping));
                }
            }
        }
    }
}

/// Hands `dg` to the sink if it is a Mic frame, a MicEvent or a ClockPong of the streaming
/// connection, or emits it as [`ServerEvent::PoseSample`] if it is a PoseSample from a `Ready`
/// phone that negotiated Pose (never through the Mic slot: Pose does not touch the audio path).
fn deliver(
    sh: &Shared,
    id: u64,
    fp: [u8; 32],
    flags: &ConnFlags,
    dg: &[u8],
    arrival_us: u64,
) -> bool {
    let Some(kind) = dg.get(..2) else {
        return false;
    };
    if kind == DG_POSE_SAMPLE {
        let allowed = flags.ready.load(Ordering::Relaxed)
            && flags.pose.load(Ordering::Relaxed)
            && sh.pose_wanted.load(Ordering::Relaxed);
        return match decode(dg) {
            Ok(Datagram::Pose(p)) if allowed => {
                sh.emit(ServerEvent::PoseSample { fp, sample: p });
                true
            }
            _ => false,
        };
    }
    if ![DG_MIC_FRAME, DG_MIC_EVENT, DG_CLOCK_PONG]
        .iter()
        .any(|k| k == kind)
    {
        return false;
    }
    let mut slot = lock(&sh.mic);
    if slot.conn != Some(id) {
        return false;
    }
    slot.sink.on_datagram(dg, arrival_us);
    true
}

/// ClockPing schedule of one connection.
#[derive(Default)]
struct Pinger {
    last: Option<Instant>,
    /// Id of the server's own (liveness) pings.
    own_id: u32,
    /// `(id, t0)` of the last own pings, so their late pongs never reach the sink once the
    /// connection starts streaming.
    recent_own: [(u32, u64); OWN_PINGS_KEPT],
}

impl Pinger {
    /// Whether `dg` is a ClockPong answering one of the server's own pings.
    fn is_own_pong(&self, dg: &[u8]) -> bool {
        if dg.get(..2) != Some(&DG_CLOCK_PONG[..]) {
            return false;
        }
        match decode(dg) {
            Ok(Datagram::ClockPong { id, t0, .. }) => self
                .recent_own
                .iter()
                .any(|&(own, t)| own == id && t == t0 && own != 0),
            _ => false,
        }
    }

    /// A ClockPing in `buf` if one is due; returns its length (0 = none).
    fn make(&mut self, sh: &Shared, id: u64, ready: bool, buf: &mut [u8]) -> usize {
        let mut slot = lock(&sh.mic);
        let streaming = slot.conn == Some(id);
        if !streaming && !ready {
            return 0;
        }
        let now = Instant::now();
        let period = match slot.started_at {
            _ if !streaming => PING_IDLE,
            Some(t) if now - t >= PING_FAST_FOR => PING_SLOW,
            _ => PING_FAST,
        };
        if self.last.is_some_and(|t| now - t + PING_SLACK < period) {
            return 0;
        }
        self.last = Some(now);
        if streaming {
            return slot.sink.make_clock_ping((sh.clock)(), buf).min(buf.len());
        }
        drop(slot);
        self.own_id = self.own_id.wrapping_add(1);
        let t0 = (sh.clock)();
        self.recent_own[self.own_id as usize % OWN_PINGS_KEPT] = (self.own_id, t0);
        encode_clock_ping(self.own_id, t0, buf).unwrap_or(0)
    }
}

/// Rotates the pairing token on schedule and announces each new QR, until the window closes.
async fn rotation_loop(sh: Arc<Shared>) {
    let mut next = tokio::time::Instant::now() + sh.timing.lifetime;
    loop {
        tokio::time::sleep_until(next).await;
        let rotated = sh.trust.with_window(|w| match w {
            Some(w) if w.is_open() => Some(w.rotate_if_due(Instant::now()).then(|| w.token())),
            _ => None,
        });
        match rotated {
            None => return,
            Some(Some(token)) => {
                let info = sh.pairing_info(&lock(&sh.pairing).addrs, token);
                sh.emit(ServerEvent::PairingCode(info));
                next = tokio::time::Instant::now() + sh.timing.lifetime;
            }
            Some(None) => next = tokio::time::Instant::now() + ROTATE_RETRY,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_keeps_char_boundaries() {
        assert_eq!(truncate("abc", 5), "abc");
        assert_eq!(truncate("abcdef", 3), "abc");
        // "é" is two bytes: cutting at 2 would split it.
        assert_eq!(truncate("aé", 2), "a");
    }

    #[test]
    fn pc_modules_are_control_mic_and_pose() {
        assert_eq!(PC_MODULES, 0b10_0011);
    }

    #[test]
    fn own_pongs_are_recognised() {
        let mut p = Pinger {
            own_id: 7,
            ..Pinger::default()
        };
        p.recent_own[3] = (7, 1_234);
        let mut buf = [0u8; 64];
        let n = pcphonic_proto::datagram::encode_clock_pong(7, 1_234, 5, 6, &mut buf).unwrap();
        assert!(p.is_own_pong(&buf[..n]));
        // Same id, another t0 (a sink ping): not ours.
        let n = pcphonic_proto::datagram::encode_clock_pong(7, 99, 5, 6, &mut buf).unwrap();
        assert!(!p.is_own_pong(&buf[..n]));
        // A fresh pinger knows no pings (id 0 never sent).
        let n = pcphonic_proto::datagram::encode_clock_pong(0, 0, 5, 6, &mut buf).unwrap();
        assert!(!Pinger::default().is_own_pong(&buf[..n]));
    }

    #[test]
    fn event_debug_hides_personal_data() {
        let e = ServerEvent::Connected {
            fp: [0xab; 32],
            name: "Secret Phone".into(),
        };
        let s = format!("{e:?}");
        assert!(!s.contains("Secret") && !s.contains("ab"), "{s}");
    }
}
