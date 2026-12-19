//! The phone's side: pairing with a PC from its QR, connecting to a known PC, and the session
//! that follows (spec §3.3, §3.5, §4.2, §4.5, §4.8).
//!
//! A [`PhoneSession`] runs two tasks on the caller's tokio runtime: the control task (reads PC
//! messages into [`PhoneEvent`]s, writes the phone's) and the datagram task (answers each
//! ClockPing with a ClockPong at once, and notes when the PC was last heard). Mic datagrams are
//! sent synchronously from the caller's own send thread through a [`MicSender`], which holds
//! the minor-1 gate for [`MicEvent`]s. Pose samples go the same way through a [`PoseSender`],
//! which holds the minor-2 gate and the PC's last `PoseWanted` (the control task keeps it).
//!
//! Nothing here logs addresses, names, tokens, fingerprints or quinn error text.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use pcphonic_proto::control::{MAX_APP_VERSION, MAX_MODEL, MAX_NAME};
use pcphonic_proto::datagram::{
    Datagram, KIND_MIC_FRAME, MIC_EVENT_LEN, MicEvent, POSE_SAMPLE_LEN, PoseSample, decode,
    encode_clock_pong, encode_mic_event, encode_pose,
};
use pcphonic_proto::{
    ByeReason, ControlMsg, Hello, Majors, ModState, ModuleId, ModuleOpen, PROTO_MINOR, PairCode,
    PairingInfo, is_lan_addr, pc_takes_mic_events, pose_allowed,
};
use quinn::{Connection, ConnectionError, Endpoint, TransportErrorCode, VarInt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use crate::clock::Clock;
use crate::config::{Congestion, SERVER_NAME, client_config_for, session_transport_config};
use crate::framing::ControlStream;
use crate::identity::Identity;
use crate::server::{CLOSE_NORMAL, bye, truncate};
use crate::{TransportError, socket};

/// Cap on the TLS handshake with one address (spec §4.7).
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
/// Cap on the PC's answer after the handshake: its `Hello` (connect) or `PairResult` (pair).
const REPLY_TIMEOUT: Duration = Duration::from_secs(3);
/// How long [`PhoneSession::close`] waits for its `Bye` to go out.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// TLS alert `no_application_protocol`: no connection major in common (spec §4.5).
const ALERT_NO_APPLICATION_PROTOCOL: u8 = 120;
/// Modules the phone implements (`Hello` bitmask): Control, Mic and (minor ≥ 2) Pose.
const PHONE_MODULES: u32 =
    (1 << ModuleId::Control as u32) | (1 << ModuleId::Mic as u32) | (1 << ModuleId::Pose as u32);
/// Largest ClockPong.
const PONG_BUF: usize = 64;

/// Settings of a [`PhoneEndpoint`].
#[derive(Clone)]
pub struct ClientOptions {
    pub identity: Identity,
    /// `Build.MANUFACTURER + " " + Build.MODEL`; shown on the PC, never logged.
    pub device_name: String,
    pub app_version: String,
    pub congestion: Congestion,
    pub clock: Clock,
    /// Connection majors offered (one ALPN each): [`pcphonic_proto::SUPPORTED_MAJORS`] in production.
    pub majors: Majors,
}

/// A PC the phone trusts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PcTarget {
    /// SHA-256 of the PC's certificate.
    pub fp: [u8; 32],
    /// The PC's connection majors, if known (QR, probe reply or mDNS).
    pub majors: Option<Majors>,
}

impl fmt::Debug for PcTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PcTarget")
            .field("majors", &self.majors)
            .finish_non_exhaustive()
    }
}

/// Result of [`PhoneEndpoint::pair_addr`].
#[derive(Clone, PartialEq, Eq)]
pub enum PairOutcome {
    /// Paired: store the PC with this name, port and (LAN-only) addresses.
    Paired {
        pc_name: String,
        port: u16,
        addrs: Vec<IpAddr>,
    },
    /// The code expired: scan the new one.
    Expired,
    /// The code is wrong, already used, or pairing is no longer open on the PC.
    Used,
    /// The PC app is older than this one.
    UpdatePc,
    /// This app is older than the PC's.
    UpdatePhone,
    /// The versions do not match (which one is older is unknown), or the PC answered with
    /// something this version does not know.
    UpdateNeeded,
    /// No answer from the genuine PC at that address.
    Unreachable,
}

/// `Debug` hides the PC name and addresses.
impl fmt::Debug for PairOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Paired { port, addrs, .. } => f
                .debug_struct("Paired")
                .field("port", port)
                .field("addrs", &addrs.len())
                .finish_non_exhaustive(),
            Self::Expired => f.write_str("Expired"),
            Self::Used => f.write_str("Used"),
            Self::UpdatePc => f.write_str("UpdatePc"),
            Self::UpdatePhone => f.write_str("UpdatePhone"),
            Self::UpdateNeeded => f.write_str("UpdateNeeded"),
            Self::Unreachable => f.write_str("Unreachable"),
        }
    }
}

/// Why [`PhoneEndpoint::connect_addr`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConnectError {
    /// The genuine PC (it proved its pinned key) refused this phone: it was forgotten.
    #[error("the computer no longer trusts this phone")]
    Forgotten,
    /// The genuine PC said `Bye{Forgotten}` to our `Hello`: an explicit answer, final at once
    /// (spec §3.5), where a TLS refusal (`Forgotten`) needs several in a row.
    #[error("the computer said it no longer trusts this phone")]
    SaidForgotten,
    #[error("the computer's app is older than this one")]
    UpdatePc,
    #[error("this app is older than the computer's")]
    UpdatePhone,
    #[error("the apps' versions do not match")]
    UpdateNeeded,
    /// Timeout, refused, a different PC at that address, or the connection broke.
    #[error("the computer could not be reached")]
    Unreachable,
}

/// A datagram could not be sent ([`quinn::SendDatagramError`]).
pub type SendError = quinn::SendDatagramError;

/// Something the PC said or did, from [`PhoneSession::next_event`].
#[derive(Clone, PartialEq, Eq)]
pub enum PhoneEvent {
    /// `ModuleState` for the Mic: `Open` (stream, or start streaming now), `Busy` (another
    /// phone has it; stay connected and wait for `Open`), …. `Open` may arrive twice on a
    /// handover (the offer, then the answer to `ModuleOpen`): treat it as idempotent. An offer
    /// not taken up within the PC's reservation deadline is followed by `Busy` again if another
    /// phone waits, or by `Open` again if the Mic is simply free (first `ModuleOpen` wins).
    MicState(ModState),
    /// The PC's current port and LAN addresses (non-LAN ones are dropped): update the record.
    Addresses { port: u16, addrs: Vec<IpAddr> },
    /// The PC is closing the session for this reason.
    Bye(ByeReason),
    /// The connection is gone. Every later call returns `Closed` again.
    Closed,
}

/// `Debug` hides addresses.
impl fmt::Debug for PhoneEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MicState(s) => f.debug_tuple("MicState").field(s).finish(),
            Self::Addresses { port, addrs } => f
                .debug_struct("Addresses")
                .field("port", port)
                .field("addrs", &addrs.len())
                .finish(),
            Self::Bye(r) => f.debug_tuple("Bye").field(r).finish(),
            Self::Closed => f.write_str("Closed"),
        }
    }
}

/// The phone's QUIC endpoint (client only, any local port).
pub struct PhoneEndpoint {
    endpoint: Endpoint,
    opts: ClientOptions,
}

impl PhoneEndpoint {
    /// Binds a fresh UDP port. Must be called inside a tokio runtime.
    pub fn bind(opts: ClientOptions) -> Result<Self, TransportError> {
        let endpoint = socket::make_endpoint(socket::bind_udp(0)?, None)?;
        Ok(Self { endpoint, opts })
    }

    /// Moves every connection to a fresh UDP socket (after a network change), so quinn
    /// migrates the path.
    pub fn rebind(&self) -> std::io::Result<()> {
        self.endpoint.rebind(socket::bind_udp(0)?)
    }

    /// Pairs with the PC of a scanned QR at one of its addresses.
    pub async fn pair_addr(&self, info: &PairingInfo, addr: SocketAddr) -> PairOutcome {
        match self
            .handshake(info.cert_fingerprint, info.majors, addr)
            .await
        {
            Ok(conn) => self.finish_pair(conn, info).await,
            Err(e) => pair_failure(e),
        }
    }

    /// Connects to a trusted PC at one address and starts the session.
    pub async fn connect_addr(
        &self,
        pc: &PcTarget,
        addr: SocketAddr,
    ) -> Result<PhoneSession, ConnectError> {
        let conn = self.handshake(pc.fp, pc.majors, addr).await?;
        self.finish_connect(conn, pc).await
    }

    /// Sends the token over a connection to the genuine PC and reads its answer.
    pub(crate) async fn finish_pair(&self, conn: Handshaken, info: &PairingInfo) -> PairOutcome {
        let answer = tokio::time::timeout(
            REPLY_TIMEOUT,
            pair_exchange(&conn.conn, self.hello(), info.token),
        )
        .await;
        let out = match answer {
            Ok(Some(out)) => out,
            Ok(None) => pair_failure(conn.lost(info.majors, self.opts.majors)),
            Err(_) => PairOutcome::Unreachable,
        };
        conn.conn.close(VarInt::from_u32(CLOSE_NORMAL), b"");
        out
    }

    /// Says `Hello` over a connection to the genuine PC and starts the session.
    pub(crate) async fn finish_connect(
        &self,
        conn: Handshaken,
        pc: &PcTarget,
    ) -> Result<PhoneSession, ConnectError> {
        let started =
            tokio::time::timeout(REPLY_TIMEOUT, open_control(&conn.conn, self.hello())).await;
        let fail = |e: ConnectError| {
            conn.conn.close(VarInt::from_u32(CLOSE_NORMAL), b"");
            Err(e)
        };
        match started {
            Ok(Ok((ctl, pc_hello))) => Ok(PhoneSession::start(
                conn.conn.clone(),
                ctl,
                Arc::clone(&self.opts.clock),
                pc_hello,
            )),
            Ok(Err(Some(ByeReason::Forgotten))) => fail(ConnectError::SaidForgotten),
            Ok(Err(Some(ByeReason::UpdateNeeded))) => fail(ConnectError::UpdateNeeded),
            Ok(Err(Some(_))) => fail(ConnectError::Unreachable),
            Ok(Err(None)) => fail(conn.lost(pc.majors, self.opts.majors)),
            Err(_) => fail(ConnectError::Unreachable),
        }
    }

    fn hello(&self) -> ControlMsg {
        ControlMsg::Hello(Hello {
            minor: PROTO_MINOR,
            app_version: truncate(&self.opts.app_version, MAX_APP_VERSION),
            name: truncate(&self.opts.device_name, MAX_NAME),
            modules: PHONE_MODULES,
        })
    }

    /// A TLS-authenticated connection to the PC pinned by `fp`.
    pub(crate) async fn handshake(
        &self,
        fp: [u8; 32],
        pc_majors: Option<Majors>,
        addr: SocketAddr,
    ) -> Result<Handshaken, ConnectError> {
        let o = &self.opts;
        let (mut cfg, verified) =
            client_config_for(&o.identity, fp, o.congestion, o.majors.as_slice())
                .map_err(|_| ConnectError::Unreachable)?;
        cfg.transport_config(Arc::new(session_transport_config(o.congestion, false)));
        let connecting = self
            .endpoint
            .connect_with(cfg, addr, SERVER_NAME)
            .map_err(|_| ConnectError::Unreachable)?;
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, connecting).await {
            Ok(Ok(conn)) => Ok(Handshaken { conn, verified }),
            Ok(Err(e)) => Err(classify(
                &e,
                verified.load(Ordering::SeqCst),
                pc_majors,
                o.majors,
            )),
            Err(_) => Err(ConnectError::Unreachable),
        }
    }
}

/// A connection whose TLS handshake finished on the phone's side. In TLS 1.3 the PC judges the
/// phone's certificate after that, so a refusal can still arrive as the connection closing.
pub(crate) struct Handshaken {
    conn: Connection,
    verified: Arc<AtomicBool>,
}

impl Handshaken {
    /// Why the connection was lost (after the handshake).
    fn lost(&self, pc_majors: Option<Majors>, ours: Majors) -> ConnectError {
        match self.conn.close_reason() {
            Some(e) => classify(&e, self.verified.load(Ordering::SeqCst), pc_majors, ours),
            None => ConnectError::Unreachable,
        }
    }
}

/// Classifies a failed connection (spec §3.5, §4.5): no common major → which side to update;
/// any other TLS alert from a PC that already proved its pinned key → this phone was
/// forgotten; anything else (timeout, pin mismatch, refused) → unreachable.
fn classify(
    e: &ConnectionError,
    verified: bool,
    pc_majors: Option<Majors>,
    ours: Majors,
) -> ConnectError {
    let ConnectionError::ConnectionClosed(close) = e else {
        return ConnectError::Unreachable;
    };
    if close.error_code == TransportErrorCode::crypto(ALERT_NO_APPLICATION_PROTOCOL) {
        return match pc_majors {
            Some(pc) if pc.max() < ours.min() => ConnectError::UpdatePc,
            Some(pc) if pc.min() > ours.max() => ConnectError::UpdatePhone,
            _ => ConnectError::UpdateNeeded,
        };
    }
    let is_tls_alert = (0x100..=0x1ff).contains(&u64::from(close.error_code));
    if is_tls_alert && verified {
        ConnectError::Forgotten
    } else {
        ConnectError::Unreachable
    }
}

/// A connection failure while pairing. A refusal by the genuine PC means no pairing window is
/// open any more: the code was used (or pairing was cancelled).
pub(crate) fn pair_failure(e: ConnectError) -> PairOutcome {
    match e {
        ConnectError::Forgotten | ConnectError::SaidForgotten => PairOutcome::Used,
        ConnectError::UpdatePc => PairOutcome::UpdatePc,
        ConnectError::UpdatePhone => PairOutcome::UpdatePhone,
        ConnectError::UpdateNeeded => PairOutcome::UpdateNeeded,
        ConnectError::Unreachable => PairOutcome::Unreachable,
    }
}

/// Only LAN addresses are kept from what a PC advertises.
fn lan_only(addrs: Vec<IpAddr>) -> Vec<IpAddr> {
    addrs.into_iter().filter(|a| is_lan_addr(*a)).collect()
}

/// `Hello` + `PairRequest`, then the answer. `None` = the connection or stream broke.
async fn pair_exchange(
    conn: &Connection,
    hello: ControlMsg,
    token: [u8; 16],
) -> Option<PairOutcome> {
    let (send, recv) = conn.open_bi().await.ok()?;
    let mut ctl = ControlStream::new(send, recv);
    ctl.send(&hello).await.ok()?;
    ctl.send(&ControlMsg::PairRequest { token }).await.ok()?;
    let mut pc_name = None;
    let mut addresses = None;
    loop {
        match ctl.recv().await.ok()?? {
            ControlMsg::PairResult { code, pc_name: n } => match code {
                PairCode::Ok => pc_name = Some(n.unwrap_or_default()),
                PairCode::Expired => return Some(PairOutcome::Expired),
                PairCode::WrongOrUsed | PairCode::WindowClosed => return Some(PairOutcome::Used),
                PairCode::Other(_) => return Some(PairOutcome::UpdateNeeded),
            },
            // A trusted phone re-pairing gets these before the result; a new one after it.
            ControlMsg::Addresses { port, addrs } => addresses = Some((port, lan_only(addrs))),
            ControlMsg::Bye(_) => return None,
            _ => {}
        }
        if let (Some(name), Some((port, addrs))) = (&pc_name, &addresses) {
            return Some(PairOutcome::Paired {
                pc_name: name.clone(),
                port: *port,
                addrs: addrs.clone(),
            });
        }
    }
}

/// Opens the control stream, sends `Hello` and waits for the PC's; returns the stream and the
/// PC's `Hello`. `Err(Some(reason))` if the PC said `Bye` instead; `Err(None)` if the
/// connection or stream broke.
async fn open_control(
    conn: &Connection,
    hello: ControlMsg,
) -> Result<(ControlStream, Hello), Option<ByeReason>> {
    let (send, recv) = conn.open_bi().await.map_err(|_| None)?;
    let mut ctl = ControlStream::new(send, recv);
    ctl.send(&hello).await.map_err(|_| None)?;
    loop {
        match ctl.recv().await {
            Ok(Some(ControlMsg::Hello(h))) => return Ok((ctl, h)),
            Ok(Some(ControlMsg::Bye(reason))) => return Err(Some(reason)),
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => return Err(None),
        }
    }
}

enum Cmd {
    Send(ControlMsg, oneshot::Sender<Result<(), TransportError>>),
    Bye(ByeReason, oneshot::Sender<()>),
}

/// A [`MicSender`] refused or failed to send a datagram.
#[derive(Debug, thiserror::Error)]
pub enum MicSendError {
    /// [`MicSender::send_frame`] takes only Mic frames (module 1, kind 0).
    #[error("not a Mic frame")]
    NotAFrame,
    #[error("the datagram could not be sent")]
    Send(#[from] SendError),
}

/// Sends the phone's Mic datagrams on one session's connection: the only public way to send
/// them. Frames always; [`MicEvent`]s only to a PC whose `Hello.minor` is at least
/// [`pcphonic_proto::MIC_EVENT_MIN_MINOR`], so an older PC never receives (and counts) them.
/// A cheap handle (`Clone`), synchronous, never waits; nothing allocates when the caller
/// supplies pooled buffers.
#[derive(Clone)]
pub struct MicSender {
    conn: Connection,
    pc_minor: u8,
}

impl MicSender {
    /// The PC's protocol minor (its `Hello`).
    pub fn pc_minor(&self) -> u8 {
        self.pc_minor
    }

    /// Whether this PC takes [`MicEvent`]s.
    pub fn takes_events(&self) -> bool {
        pc_takes_mic_events(self.pc_minor)
    }

    /// Queues one Mic frame datagram (as made by `encode_mic`). When quinn's small send buffer
    /// is full the *oldest* queued datagram is dropped, so a stall costs old audio, not delay.
    /// Anything that is not a Mic frame is refused ([`MicSendError::NotAFrame`]).
    pub fn send_frame(&self, dg: Bytes) -> Result<(), MicSendError> {
        if !is_mic_frame(&dg) {
            return Err(MicSendError::NotAFrame);
        }
        Ok(self.conn.send_datagram(dg)?)
    }

    /// [`MicSender::send_frame`], waiting for room in quinn's send buffer instead of dropping
    /// the oldest datagram (tests and bulk transfers; never on the real-time send thread).
    pub async fn send_frame_wait(&self, dg: Bytes) -> Result<(), MicSendError> {
        if !is_mic_frame(&dg) {
            return Err(MicSendError::NotAFrame);
        }
        Ok(self.conn.send_datagram_wait(dg).await?)
    }

    /// Queues one [`MicEvent`] datagram, encoded into `buf` (a pooled buffer of at least
    /// [`MIC_EVENT_LEN`] bytes: then nothing allocates). `Ok(false)` and nothing sent when the
    /// PC does not take events. The phone sends each event before the next Mic frame, three
    /// times (same `event_seq`) to survive loss.
    pub fn send_event(&self, e: &MicEvent, mut buf: BytesMut) -> Result<bool, MicSendError> {
        if !self.takes_events() {
            return Ok(false);
        }
        if buf.len() < MIC_EVENT_LEN {
            // Only a caller that ignored the doc gets here: correct, but it may allocate.
            buf.resize(MIC_EVENT_LEN, 0);
        }
        let Ok(n) = encode_mic_event(e, &mut buf) else {
            return Ok(false);
        };
        buf.truncate(n);
        self.conn.send_datagram(buf.freeze())?;
        Ok(true)
    }

    /// The connection's identity (changes when the session moves to a new connection).
    pub fn stable_id(&self) -> usize {
        self.conn.stable_id()
    }

    /// Why the connection closed (`None` while it is open).
    pub fn close_reason(&self) -> Option<ConnectionError> {
        self.conn.close_reason()
    }

    /// The connection's statistics.
    pub fn stats(&self) -> quinn::ConnectionStats {
        self.conn.stats()
    }
}

/// Whether `dg` starts like a Mic frame (module 1, kind 0).
fn is_mic_frame(dg: &[u8]) -> bool {
    dg.get(..2) == Some(&[ModuleId::Mic as u8, KIND_MIC_FRAME][..])
}

/// Sends the phone's [`PoseSample`]s on one session's connection: the only public way to send
/// them. Only to a PC that negotiated Pose (both `Hello.minor` ≥
/// [`pcphonic_proto::POSE_MIN_MINOR`], PC `Hello.modules` bit 5), and only while that PC wants
/// them (its last `PoseWanted`; `false` on a new connection). A cheap handle (`Clone`),
/// synchronous, never waits; nothing allocates when the caller supplies pooled buffers. Whether
/// the Mic runs is the caller's rule, not this handle's.
#[derive(Clone)]
pub struct PoseSender {
    conn: Connection,
    /// The PC negotiated Pose.
    allowed: bool,
    /// The PC's last `PoseWanted` (only ever `true` when `allowed`).
    wanted: Arc<AtomicBool>,
}

impl PoseSender {
    /// Whether the PC wants Pose now.
    pub fn wanted(&self) -> bool {
        self.wanted.load(Ordering::Relaxed)
    }

    /// Queues one [`PoseSample`] datagram, encoded into `buf` (a pooled buffer of at least
    /// [`POSE_SAMPLE_LEN`] bytes: then nothing allocates). `Ok(false)` and nothing sent when the
    /// PC does not take Pose, does not want it now, or quinn's datagram send buffer has no room:
    /// Pose is shed first and never pushes out queued audio. A lost sample is never retried.
    pub fn send(&self, p: &PoseSample, mut buf: BytesMut) -> Result<bool, MicSendError> {
        if !self.allowed || !self.wanted() {
            return Ok(false);
        }
        if buf.len() < POSE_SAMPLE_LEN {
            // Only a caller that ignored the doc gets here: correct, but it may allocate.
            buf.resize(POSE_SAMPLE_LEN, 0);
        }
        let Ok(n) = encode_pose(p, &mut buf) else {
            return Ok(false);
        };
        if self.conn.datagram_send_buffer_space() < n {
            return Ok(false);
        }
        buf.truncate(n);
        self.conn.send_datagram(buf.freeze())?;
        Ok(true)
    }
}

/// A live session with a PC.
pub struct PhoneSession {
    conn: Connection,
    cmds: UnboundedSender<Cmd>,
    events: UnboundedReceiver<PhoneEvent>,
    last_heard: Arc<AtomicU64>,
    /// The PC's protocol minor, from its `Hello`.
    pc_minor: u8,
    pose: PoseSender,
}

impl PhoneSession {
    fn start(conn: Connection, ctl: ControlStream, clock: Clock, pc: Hello) -> Self {
        let (cmds, cmd_rx) = unbounded_channel();
        let (ev_tx, events) = unbounded_channel();
        let last_heard = Arc::new(AtomicU64::new(clock()));
        let pose = PoseSender {
            conn: conn.clone(),
            allowed: pose_allowed(pc.minor, PROTO_MINOR)
                && pc.modules & (1 << ModuleId::Pose as u32) != 0,
            wanted: Arc::new(AtomicBool::new(false)),
        };
        tokio::spawn(control_task(
            conn.clone(),
            ctl,
            cmd_rx,
            ev_tx,
            pose.allowed.then(|| Arc::clone(&pose.wanted)),
        ));
        tokio::spawn(datagram_task(conn.clone(), clock, Arc::clone(&last_heard)));
        Self {
            conn,
            cmds,
            events,
            last_heard,
            pc_minor: pc.minor,
            pose,
        }
    }

    /// Whether the PC wants Pose now (its last `PoseWanted`; `false` on a new connection and
    /// always `false` for a PC that did not negotiate Pose).
    pub fn pose_wanted(&self) -> bool {
        self.pose.wanted()
    }

    /// Queues one Pose sample (see [`PoseSender::send`]).
    pub fn send_pose(&self, p: &PoseSample, buf: BytesMut) -> Result<bool, MicSendError> {
        self.pose.send(p, buf)
    }

    /// The handle a sensor thread sends Pose samples with.
    pub fn pose_sender(&self) -> PoseSender {
        self.pose.clone()
    }

    /// Tells the PC what this phone looks like (`PhoneShape`; once after connecting). `model`
    /// is `Build.MANUFACTURER + " " + Build.MODEL`, cut to 48 bytes; screen sizes in tenths of a
    /// millimetre, 0 when unknown. `Ok(false)` and nothing sent to a PC older than minor 2.
    pub async fn send_shape(
        &mut self,
        model: &str,
        screen_w: u16,
        screen_h: u16,
    ) -> Result<bool, TransportError> {
        if !pose_allowed(self.pc_minor, PROTO_MINOR) {
            return Ok(false);
        }
        let msg = ControlMsg::PhoneShape {
            model: truncate(model, MAX_MODEL),
            screen_w,
            screen_h,
        };
        let (ack, done) = oneshot::channel();
        self.cmds
            .send(Cmd::Send(msg, ack))
            .map_err(|_| TransportError::ControlClosed)?;
        done.await.map_err(|_| TransportError::ControlClosed)??;
        Ok(true)
    }

    /// Queues one Mic frame (see [`MicSender::send_frame`]).
    pub fn send_mic(&self, dg: Bytes) -> Result<(), MicSendError> {
        self.mic_sender().send_frame(dg)
    }

    /// The PC's protocol minor (its `Hello`), which says which optional datagrams it decodes.
    pub fn pc_minor(&self) -> u8 {
        self.pc_minor
    }

    /// The handle the phone's send thread sends Mic datagrams with. It carries the PC's minor,
    /// so moving the send thread to another session moves the gate with it.
    pub fn mic_sender(&self) -> MicSender {
        MicSender {
            conn: self.conn.clone(),
            pc_minor: self.pc_minor,
        }
    }

    /// The PC's address on this connection.
    pub fn remote_address(&self) -> SocketAddr {
        self.conn.remote_address()
    }

    /// The largest datagram the connection can carry now (`None`: datagrams unsupported).
    pub fn max_datagram_size(&self) -> Option<usize> {
        self.conn.max_datagram_size()
    }

    /// Asks to stream the Mic. The answer arrives as [`PhoneEvent::MicState`].
    pub async fn open_mic(&mut self, open: ModuleOpen) -> Result<(), TransportError> {
        let (ack, done) = oneshot::channel();
        self.cmds
            .send(Cmd::Send(ControlMsg::ModuleOpen(open), ack))
            .map_err(|_| TransportError::ControlClosed)?;
        done.await.map_err(|_| TransportError::ControlClosed)?
    }

    /// Stops streaming the Mic (sent as `ModuleState{Mic, Closed}`), freeing it for another
    /// phone; the session stays up.
    pub async fn close_mic(&mut self) {
        let (ack, done) = oneshot::channel();
        let msg = ControlMsg::ModuleState {
            module: ModuleId::Mic as u8,
            state: ModState::Closed,
        };
        if self.cmds.send(Cmd::Send(msg, ack)).is_ok() {
            let _ = done.await;
        }
    }

    /// Tells the PC this phone has no usable motion sensor (`ModuleState{Pose, Unsupported}`),
    /// once, in answer to its first `PoseWanted{on: true}`. Nothing is sent to a PC older than
    /// minor 2 (it never asks).
    pub async fn pose_unsupported(&mut self) {
        if !pose_allowed(self.pc_minor, PROTO_MINOR) {
            return;
        }
        let (ack, done) = oneshot::channel();
        let msg = ControlMsg::ModuleState {
            module: ModuleId::Pose as u8,
            state: ModState::Unsupported,
        };
        if self.cmds.send(Cmd::Send(msg, ack)).is_ok() {
            let _ = done.await;
        }
    }

    /// The next thing the PC said or did.
    pub async fn next_event(&mut self) -> PhoneEvent {
        self.events.recv().await.unwrap_or(PhoneEvent::Closed)
    }

    /// When a datagram (audio or ClockPing) last arrived from the PC, on the phone's clock (µs).
    /// Starts at the session's start.
    pub fn last_heard_us(&self) -> u64 {
        self.last_heard.load(Ordering::Relaxed)
    }

    /// QUIC's round-trip estimate.
    pub fn rtt(&self) -> Duration {
        self.conn.rtt()
    }

    /// Says `Bye` and closes (waits at most about a second).
    pub async fn close(self, reason: ByeReason) {
        let (ack, done) = oneshot::channel();
        if self.cmds.send(Cmd::Bye(reason, ack)).is_ok() {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, done).await;
        }
        self.conn.close(VarInt::from_u32(CLOSE_NORMAL), b"");
    }
}

fn to_event(msg: ControlMsg) -> Option<PhoneEvent> {
    match msg {
        ControlMsg::ModuleState { module, state } if module == ModuleId::Mic as u8 => {
            Some(PhoneEvent::MicState(state))
        }
        ControlMsg::Addresses { port, addrs } => Some(PhoneEvent::Addresses {
            port,
            addrs: lan_only(addrs),
        }),
        ControlMsg::Bye(reason) => Some(PhoneEvent::Bye(reason)),
        _ => None,
    }
}

/// `pose_wanted`: where the PC's `PoseWanted` goes, `None` when the PC did not negotiate Pose
/// (then a `PoseWanted` from it is ignored).
async fn control_task(
    conn: Connection,
    mut ctl: ControlStream,
    mut cmds: UnboundedReceiver<Cmd>,
    events: UnboundedSender<PhoneEvent>,
    pose_wanted: Option<Arc<AtomicBool>>,
) {
    loop {
        // Cancel-safe branches only; writes happen outside the `select!`. Reading comes first
        // so a `Bye` already received is delivered before the close that follows it.
        tokio::select! {
            biased;
            msg = ctl.recv() => match msg {
                Ok(Some(ControlMsg::PoseWanted { on })) => {
                    if let Some(w) = &pose_wanted {
                        w.store(on, Ordering::Relaxed);
                    }
                }
                Ok(Some(msg)) => {
                    if let Some(e) = to_event(msg) {
                        let _ = events.send(e);
                    }
                }
                Ok(None) | Err(_) => break,
            },
            cmd = cmds.recv() => match cmd {
                Some(Cmd::Send(msg, ack)) => {
                    let _ = ack.send(ctl.send(&msg).await);
                }
                Some(Cmd::Bye(reason, ack)) => {
                    bye(&conn, &mut ctl, reason).await;
                    let _ = ack.send(());
                    break;
                }
                // The session was dropped.
                None => break,
            },
            _ = conn.closed() => break,
        }
    }
    conn.close(VarInt::from_u32(CLOSE_NORMAL), b"");
    let _ = events.send(PhoneEvent::Closed);
}

/// Answers ClockPings at once (t1 = arrival, t2 = just before sending, phone clock) and notes
/// when the PC was last heard.
async fn datagram_task(conn: Connection, clock: Clock, last_heard: Arc<AtomicU64>) {
    let mut buf = [0u8; PONG_BUF];
    while let Ok(dg) = conn.read_datagram().await {
        let t1 = clock();
        last_heard.store(t1, Ordering::Relaxed);
        if let Ok(Datagram::ClockPing { id, t0 }) = decode(&dg) {
            let t2 = clock();
            if let Ok(n) = encode_clock_pong(id, t0, t1, t2, &mut buf) {
                let _ = conn.send_datagram(Bytes::copy_from_slice(&buf[..n]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quinn::ConnectionClose;

    fn closed_with(code: TransportErrorCode) -> ConnectionError {
        ConnectionError::ConnectionClosed(ConnectionClose {
            error_code: code,
            frame_type: None,
            reason: Bytes::new(),
        })
    }

    fn m(list: &[u8]) -> Majors {
        Majors::new(list).unwrap()
    }

    #[test]
    fn alpn_alert_picks_the_side_to_update() {
        let e = closed_with(TransportErrorCode::crypto(120));
        let ours = m(&[2]);
        assert_eq!(
            classify(&e, false, Some(m(&[1])), ours),
            ConnectError::UpdatePc
        );
        assert_eq!(
            classify(&e, false, Some(m(&[3, 4])), ours),
            ConnectError::UpdatePhone
        );
        assert_eq!(classify(&e, false, None, ours), ConnectError::UpdateNeeded);
        // Overlapping lists that still failed: unknown which side.
        assert_eq!(
            classify(&e, true, Some(m(&[1, 3])), ours),
            ConnectError::UpdateNeeded
        );
    }

    #[test]
    fn other_alerts_are_forgotten_only_after_the_pc_proved_its_key() {
        let e = closed_with(TransportErrorCode::crypto(42));
        assert_eq!(classify(&e, true, None, m(&[2])), ConnectError::Forgotten);
        assert_eq!(
            classify(&e, false, None, m(&[2])),
            ConnectError::Unreachable
        );
        assert_eq!(
            classify(&ConnectionError::TimedOut, true, None, m(&[2])),
            ConnectError::Unreachable
        );
        // A non-TLS transport error is not a refusal.
        let proto = closed_with(TransportErrorCode::PROTOCOL_VIOLATION);
        assert_eq!(
            classify(&proto, true, None, m(&[2])),
            ConnectError::Unreachable
        );
    }

    #[test]
    fn pair_failures_map_to_outcomes() {
        assert_eq!(pair_failure(ConnectError::Forgotten), PairOutcome::Used);
        assert_eq!(
            pair_failure(ConnectError::Unreachable),
            PairOutcome::Unreachable
        );
        assert_eq!(pair_failure(ConnectError::UpdatePc), PairOutcome::UpdatePc);
    }

    #[test]
    fn non_lan_addresses_are_dropped() {
        let a: Vec<IpAddr> = vec![
            "192.168.1.2".parse().unwrap(),
            "8.8.8.8".parse().unwrap(),
            "fd00::1".parse().unwrap(),
        ];
        let kept = lan_only(a);
        assert!(kept.contains(&"192.168.1.2".parse::<IpAddr>().unwrap()));
        assert!(!kept.contains(&"8.8.8.8".parse::<IpAddr>().unwrap()));
    }

    #[test]
    fn debug_hides_names_and_addresses() {
        let p = PairOutcome::Paired {
            pc_name: "SECRET-PC".into(),
            port: 1,
            addrs: vec!["192.168.1.2".parse().unwrap()],
        };
        let s = format!("{p:?}");
        assert!(!s.contains("SECRET") && !s.contains("192"), "{s}");
        let e = PhoneEvent::Addresses {
            port: 1,
            addrs: vec!["192.168.1.2".parse().unwrap()],
        };
        assert!(!format!("{e:?}").contains("192"));
    }
}
