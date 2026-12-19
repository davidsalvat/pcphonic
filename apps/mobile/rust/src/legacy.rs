//! The phase-1 engine (developer menu `DevTransport::UdpLegacy`, kept for the A/B comparison
//! and deleted with all phase-1 UDP code after task 8b): plain, unencrypted UDP, no pairing.
//! Behaviour unchanged from phase 1.
//!
//! Two threads over one UDP socket:
//!
//! - **Receive thread** ([`run_receiver`]): the only caller of [`UdpLink::recv`] (it sets the
//!   read timeout on the shared socket on every call). While no computer is known it runs
//!   discovery rounds (one hello every 500 ms, forever, until stopped); afterwards it answers
//!   clock-sync pings with pongs and returns to searching when the computer sends `Stop`.
//! - **Send thread** ([`run_sender`]): drains the capture ring and sends every frame the moment
//!   it is ready. It never waits on a socket timeout: the microphone callback wakes it with
//!   `Thread::unpark` as soon as a whole frame is queued, and `park_timeout` is only a safety net.
//!
//! Neither thread logs addresses, the session id or the device name.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pcphonic_engine::{SendSide, sender};
use pcphonic_proto::Packet;
use pcphonic_proto::wire::{MAX_DATAGRAM, MAX_DEVICE_NAME, decode, encode};
use pcphonic_transport::legacy::{UdpLink, find_pc_at};
use tracing::{debug, info, warn};

use crate::api::{EngineError, EngineState, InputPreset, truncate_name};
use crate::capture::{self, CallbackState, CaptureCounters, CaptureInfo};
use crate::clock;
use crate::mic::RING_FRAMES;

/// A running phase-1 engine.
pub struct LegacyEngine {
    shared: Arc<Shared>,
    counters: Arc<CaptureCounters>,
    info: CaptureInfo,
    capture: capture::CaptureHandle,
    send_thread: JoinHandle<()>,
    recv_thread: JoinHandle<()>,
    /// Kept to send the final `Stop`.
    link: UdpLink,
    session_id: u64,
}

/// Counters for `stats`.
pub struct LegacyStats {
    pub state: EngineState,
    pub frames_sent: u64,
    pub overruns: u64,
    pub exclusive_granted: bool,
    pub burst_frames: u32,
    pub timestamp_fallbacks: u64,
}

fn random_session_id() -> u64 {
    // `RandomState` is seeded from the OS random source; good enough to tell sessions apart.
    RandomState::new().hash_one(clock::now_us())
}

impl LegacyEngine {
    /// Opens the microphone, then searches the computer at `discovery_target` (the LAN
    /// broadcast address in production) and sends it the audio.
    pub fn start(
        preset: InputPreset,
        frame_len: usize,
        device_name: &str,
        discovery_target: SocketAddr,
    ) -> Result<Self, EngineError> {
        let net = |e: &dyn std::fmt::Display| EngineError::Network(e.to_string());
        let link = UdpLink::bind(0).map_err(|e| net(&e))?;
        let send_link = link.try_clone().map_err(|e| net(&e))?;
        let recv_link = link.try_clone().map_err(|e| net(&e))?;

        let (capture_side, mut send_side) = sender(frame_len, RING_FRAMES);
        let shared = Arc::new(Shared::default());
        let send_shared = Arc::clone(&shared);
        let send_thread = thread::Builder::new()
            .name("pcphonic-send".into())
            .spawn(move || run_sender(&send_link, &mut send_side, &send_shared))
            .map_err(|e| net(&e))?;
        let stop_sender = |shared: &Shared, send_thread: JoinHandle<()>| {
            shared.stop.store(true, Ordering::Relaxed);
            send_thread.thread().unpark();
            let _ = send_thread.join();
        };

        let counters = Arc::new(CaptureCounters::default());
        let state = CallbackState::new(
            capture_side,
            frame_len,
            send_thread.thread().clone(),
            Arc::clone(&counters),
        );
        let capture = match capture::open(preset, state, Arc::clone(&counters)) {
            Ok(c) => c,
            Err(e) => {
                stop_sender(&shared, send_thread);
                return Err(e);
            }
        };
        let info = capture.info;

        let session_id = random_session_id();
        let cfg = SessionConfig {
            session_id,
            device_name: truncate_name(device_name, MAX_DEVICE_NAME).to_owned(),
            discovery_target,
            peer_timeout: PEER_TIMEOUT,
        };
        let recv_shared = Arc::clone(&shared);
        let recv_thread = match thread::Builder::new()
            .name("pcphonic-recv".into())
            .spawn(move || run_receiver(&recv_link, &cfg, &recv_shared))
        {
            Ok(h) => h,
            Err(e) => {
                capture.stop();
                stop_sender(&shared, send_thread);
                return Err(net(&e));
            }
        };
        info!(
            exclusive = info.exclusive_granted,
            burst_frames = info.burst_frames,
            preset = ?preset,
            "phase-1 engine started"
        );
        Ok(Self {
            shared,
            counters,
            info,
            capture,
            send_thread,
            recv_thread,
            link,
            session_id,
        })
    }

    pub fn state(&self) -> EngineState {
        if self.counters.failed.load(Ordering::Relaxed) {
            EngineState::Failed
        } else if self.shared.peer.get().is_some() {
            EngineState::Streaming
        } else {
            EngineState::Searching
        }
    }

    pub fn stats(&self) -> LegacyStats {
        LegacyStats {
            state: self.state(),
            frames_sent: self.shared.frames_sent.load(Ordering::Relaxed),
            overruns: self.shared.overruns.load(Ordering::Relaxed),
            exclusive_granted: self.info.exclusive_granted,
            burst_frames: self.info.burst_frames,
            timestamp_fallbacks: self.counters.timestamp_fallbacks.load(Ordering::Relaxed),
        }
    }

    /// Stops the microphone, then the threads, then tells the computer (best effort).
    pub fn shutdown(self) {
        let stats = self.stats();
        // First the microphone, so the callback stops queueing frames and waking the sender.
        self.capture.stop();
        self.shared.stop.store(true, Ordering::Relaxed);
        self.send_thread.thread().unpark();
        if self.send_thread.join().is_err() {
            warn!("the send thread panicked");
        }
        if self.recv_thread.join().is_err() {
            warn!("the receive thread panicked");
        }
        if let Some(pc) = self.shared.peer.get() {
            let mut out = [0u8; MAX_DATAGRAM];
            if let Ok(n) = encode(
                &Packet::Stop {
                    session_id: self.session_id,
                },
                &mut out,
            ) && let Err(e) = self.link.send_to(&out[..n], pc)
            {
                warn!("cannot tell the computer that the phone stopped: {e}");
            }
        }
        info!(
            frames_sent = stats.frames_sent,
            overruns = stats.overruns,
            encode_failures = self.shared.encode_failures.load(Ordering::Relaxed),
            send_errors = self.shared.send_errors.load(Ordering::Relaxed),
            timestamp_fallbacks = stats.timestamp_fallbacks,
            "phase-1 engine stopped"
        );
    }
}

/// Interval between discovery hellos (spec §5.2).
pub const HELLO_EVERY: Duration = Duration::from_millis(500);
/// Receive timeout of the receive thread: bounds how long it takes to notice `stop`.
pub const RECV_TIMEOUT: Duration = Duration::from_millis(100);
/// Longest the send thread sleeps without being woken by the microphone callback.
pub const SEND_PARK: Duration = Duration::from_millis(20);
/// Production liveness timeout: the computer pings at 2/s, so 3 s is six missed pings.
pub const PEER_TIMEOUT: Duration = Duration::from_secs(3);

/// The computer's address, shared lock-free between the two network threads.
///
/// Packed in one `u64`: bit 48 = known, bits 16..48 = IPv4 address, bits 0..16 = port.
/// Phase 1 is IPv4 only (the link binds `0.0.0.0`).
#[derive(Debug, Default)]
pub struct Peer(AtomicU64);

const PEER_KNOWN: u64 = 1 << 48;

impl Peer {
    pub fn set(&self, addr: SocketAddrV4) {
        let packed = PEER_KNOWN | (u64::from(addr.ip().to_bits()) << 16) | u64::from(addr.port());
        self.0.store(packed, Ordering::Relaxed);
    }

    pub fn clear(&self) {
        self.0.store(0, Ordering::Relaxed);
    }

    pub fn get(&self) -> Option<SocketAddr> {
        let packed = self.0.load(Ordering::Relaxed);
        if packed & PEER_KNOWN == 0 {
            return None;
        }
        // Both casts keep exactly the bits that `set` packed.
        let ip = Ipv4Addr::from_bits((packed >> 16) as u32);
        let port = (packed & 0xFFFF) as u16;
        Some(SocketAddr::V4(SocketAddrV4::new(ip, port)))
    }
}

/// State shared by the network threads and the API. All counters are relaxed atomics.
#[derive(Debug, Default)]
pub struct Shared {
    pub stop: AtomicBool,
    pub peer: Peer,
    pub frames_sent: AtomicU64,
    /// Frames the microphone finished while the ring was full (copied from `SendSide`).
    pub overruns: AtomicU64,
    /// Frames that could not be encoded (copied from `SendSide`).
    pub encode_failures: AtomicU64,
    /// Datagrams the socket refused to send (e.g. wifi dropped for a moment).
    pub send_errors: AtomicU64,
}

/// Fixed parameters of one session.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub session_id: u64,
    /// Already truncated to `MAX_DEVICE_NAME` bytes.
    pub device_name: String,
    /// Where hellos go: the LAN broadcast address on the default port in production.
    pub discovery_target: SocketAddr,
    /// No ping from the computer for this long while streaming: back to searching.
    pub peer_timeout: Duration,
}

/// Receive thread body. Returns when `shared.stop` is set.
///
/// Stop latency: at most one discovery round (500 ms) while searching, 100 ms once connected.
/// Liveness: the computer pings at least twice a second, so no ping from it for
/// `cfg.peer_timeout` means it is gone (closed without `Stop`, or out of reach) and discovery
/// starts again.
pub fn run_receiver(link: &UdpLink, cfg: &SessionConfig, shared: &Shared) {
    let mut buf = [0u8; MAX_DATAGRAM];
    let mut out = [0u8; MAX_DATAGRAM];
    let mut last_ping = Instant::now();
    while !shared.stop.load(Ordering::Relaxed) {
        let Some(peer) = shared.peer.get() else {
            // One round = one hello, then up to HELLO_EVERY waiting for the reply.
            match find_pc_at(
                link,
                cfg.discovery_target,
                cfg.session_id,
                &cfg.device_name,
                HELLO_EVERY,
                HELLO_EVERY,
            ) {
                Ok(Some(SocketAddr::V4(pc))) => {
                    shared.peer.set(pc);
                    last_ping = Instant::now();
                    info!("computer found");
                }
                // Phase 1 is IPv4 only; nobody answered this round.
                Ok(Some(SocketAddr::V6(_)) | None) => {}
                // A send error (typically no wifi yet) is "no answer this round": wait and retry.
                Err(e) => {
                    debug!("discovery round failed: {e}");
                    thread::sleep(HELLO_EVERY);
                }
            }
            continue;
        };
        match link.recv(&mut buf, RECV_TIMEOUT) {
            Ok(Some((n, from))) => {
                let received_us = clock::now_us();
                // Only the discovered computer may ping or stop this session.
                if from == peer
                    && on_datagram(link, cfg, shared, &buf[..n], from, received_us, &mut out)
                {
                    last_ping = Instant::now();
                }
            }
            Ok(None) => {}
            Err(e) => {
                warn!("network receive error: {e}");
                thread::sleep(RECV_TIMEOUT);
            }
        }
        if shared.peer.get().is_some() && last_ping.elapsed() >= cfg.peer_timeout {
            shared.peer.clear();
            info!("the computer stopped answering; searching again");
        }
    }
}

/// Handles one datagram from the computer while connected. Returns `true` for a ping.
fn on_datagram(
    link: &UdpLink,
    cfg: &SessionConfig,
    shared: &Shared,
    datagram: &[u8],
    from: SocketAddr,
    received_us: u64,
    out: &mut [u8],
) -> bool {
    match decode(datagram) {
        Ok(Packet::Ping { id, t0 }) => {
            let pong = Packet::Pong {
                id,
                t0,
                t1: received_us,
                t2: clock::now_us(),
            };
            match encode(&pong, out) {
                Ok(n) => {
                    if let Err(e) = link.send_to(&out[..n], from) {
                        debug!("cannot answer a clock-sync ping: {e}");
                    }
                }
                Err(e) => warn!("cannot encode a clock-sync pong: {e}"),
            }
            true
        }
        Ok(Packet::Stop { session_id }) if session_id == cfg.session_id => {
            shared.peer.clear();
            info!("the computer stopped; searching again");
            false
        }
        // Late discovery replies, stops for other sessions, garbage: ignored.
        _ => false,
    }
}

/// Send thread body. Returns when `shared.stop` is set.
///
/// While no computer is known, frames are drained and discarded so the ring never fills up
/// (overruns would then only mean "the send thread was too slow").
pub fn run_sender(link: &UdpLink, send: &mut SendSide, shared: &Shared) {
    let mut out = [0u8; MAX_DATAGRAM];
    while !shared.stop.load(Ordering::Relaxed) {
        while let Some(n) = send.next_datagram(clock::now_us(), &mut out) {
            if let Some(pc) = shared.peer.get() {
                match link.send_to(&out[..n], pc) {
                    Ok(()) => shared.frames_sent.fetch_add(1, Ordering::Relaxed),
                    Err(_) => shared.send_errors.fetch_add(1, Ordering::Relaxed),
                };
            }
        }
        shared.overruns.store(send.overruns(), Ordering::Relaxed);
        shared
            .encode_failures
            .store(send.encode_failures(), Ordering::Relaxed);
        // Woken by the microphone callback as soon as a whole frame is queued (an unpark that
        // happened while draining makes this return at once, so no wake-up is lost).
        thread::park_timeout(SEND_PARK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcphonic_engine::sender;
    use pcphonic_transport::legacy::reply_to_hello;
    use std::sync::Arc;

    fn loopback(link: &UdpLink) -> SocketAddr {
        ([127, 0, 0, 1], link.local_port().unwrap()).into()
    }

    /// Waits for the first datagram matching `pred`, for at most 3 s.
    fn wait_for(
        link: &UdpLink,
        mut pred: impl FnMut(&[u8], SocketAddr) -> bool,
    ) -> Option<(Vec<u8>, SocketAddr)> {
        let mut buf = [0u8; MAX_DATAGRAM];
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            if let Some((n, from)) = link.recv(&mut buf, Duration::from_millis(50)).unwrap()
                && pred(&buf[..n], from)
            {
                return Some((buf[..n].to_vec(), from));
            }
        }
        None
    }

    /// Starts a receive thread whose discovery goes to a fake computer on loopback, and lets
    /// the fake computer answer the first hello. Returns the fake computer's link and the
    /// phone's address as seen by it.
    fn connected_phone(
        shared: &Arc<Shared>,
        session_id: u64,
        peer_timeout: Duration,
    ) -> (UdpLink, SocketAddr, thread::JoinHandle<()>) {
        let pc = UdpLink::bind(0).unwrap();
        let phone = UdpLink::bind(0).unwrap();
        let cfg = SessionConfig {
            session_id,
            device_name: "Test phone".into(),
            discovery_target: loopback(&pc),
            peer_timeout,
        };
        let s = Arc::clone(shared);
        let h = thread::spawn(move || run_receiver(&phone, &cfg, &s));
        let (_, phone_addr) = wait_for(&pc, |d, _| {
            matches!(decode(d), Ok(Packet::Hello { session_id: id, .. }) if id == session_id)
        })
        .expect("no hello");
        reply_to_hello(&pc, phone_addr, session_id).unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        while shared.peer.get().is_none() && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            shared.peer.get().map(|a| a.port()),
            Some(pc.local_port().unwrap())
        );
        (pc, phone_addr, h)
    }

    #[test]
    fn peer_round_trips_and_clears() {
        let p = Peer::default();
        assert_eq!(p.get(), None);
        let a = SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 23), 47800);
        p.set(a);
        assert_eq!(p.get(), Some(SocketAddr::V4(a)));
        p.clear();
        assert_eq!(p.get(), None);
        let zero = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);
        p.set(zero);
        assert_eq!(p.get(), Some(SocketAddr::V4(zero)));
    }

    #[test]
    fn session_answers_ping_with_pong() {
        let shared = Arc::new(Shared::default());
        let (pc, phone_addr, h) = connected_phone(&shared, 77, PEER_TIMEOUT);

        let mut out = [0u8; MAX_DATAGRAM];
        let n = encode(&Packet::Ping { id: 5, t0: 123 }, &mut out).unwrap();
        let before = clock::now_us();
        pc.send_to(&out[..n], phone_addr).unwrap();
        let (pong, _) =
            wait_for(&pc, |d, _| matches!(decode(d), Ok(Packet::Pong { .. }))).expect("no pong");
        let after = clock::now_us();
        let Ok(Packet::Pong { id, t0, t1, t2 }) = decode(&pong) else {
            panic!("not a pong");
        };
        assert_eq!((id, t0), (5, 123));
        assert!(
            before <= t1 && t1 <= t2 && t2 <= after,
            "{before} {t1} {t2} {after}"
        );

        shared.stop.store(true, Ordering::Relaxed);
        h.join().unwrap();
    }

    #[test]
    fn ping_from_a_stranger_is_not_answered() {
        let shared = Arc::new(Shared::default());
        let (_pc, phone_addr, h) = connected_phone(&shared, 55, PEER_TIMEOUT);
        let stranger = UdpLink::bind(0).unwrap();
        let mut out = [0u8; MAX_DATAGRAM];
        let n = encode(&Packet::Ping { id: 1, t0: 1 }, &mut out).unwrap();
        stranger.send_to(&out[..n], phone_addr).unwrap();
        let mut buf = [0u8; MAX_DATAGRAM];
        assert!(
            stranger
                .recv(&mut buf, Duration::from_millis(300))
                .unwrap()
                .is_none()
        );
        shared.stop.store(true, Ordering::Relaxed);
        h.join().unwrap();
    }

    #[test]
    fn silent_computer_sends_the_phone_back_to_searching() {
        let shared = Arc::new(Shared::default());
        let timeout = Duration::from_millis(400);
        let (pc, phone_addr, h) = connected_phone(&shared, 66, timeout);
        // Pings keep the session alive past the timeout.
        let mut out = [0u8; MAX_DATAGRAM];
        let n = encode(&Packet::Ping { id: 1, t0: 1 }, &mut out).unwrap();
        for _ in 0..6 {
            pc.send_to(&out[..n], phone_addr).unwrap();
            thread::sleep(Duration::from_millis(100));
        }
        assert!(shared.peer.get().is_some());
        // Then silence: back to searching, a new hello arrives.
        let start = Instant::now();
        assert!(wait_for(&pc, |d, _| matches!(decode(d), Ok(Packet::Hello { .. }))).is_some());
        assert!(start.elapsed() >= Duration::from_millis(250));
        shared.stop.store(true, Ordering::Relaxed);
        h.join().unwrap();
    }

    #[test]
    fn stop_from_the_computer_returns_to_searching() {
        let shared = Arc::new(Shared::default());
        let (pc, phone_addr, h) = connected_phone(&shared, 91, PEER_TIMEOUT);
        let mut out = [0u8; MAX_DATAGRAM];
        // A stop for another session is ignored.
        let n = encode(&Packet::Stop { session_id: 1 }, &mut out).unwrap();
        pc.send_to(&out[..n], phone_addr).unwrap();
        thread::sleep(Duration::from_millis(150));
        assert!(shared.peer.get().is_some());

        // A stop with the right session from someone other than the computer is ignored too.
        let n = encode(&Packet::Stop { session_id: 91 }, &mut out).unwrap();
        let stranger = UdpLink::bind(0).unwrap();
        stranger.send_to(&out[..n], phone_addr).unwrap();
        thread::sleep(Duration::from_millis(150));
        assert!(shared.peer.get().is_some());

        pc.send_to(&out[..n], phone_addr).unwrap();
        // Searching again: a new hello arrives.
        assert!(wait_for(&pc, |d, _| matches!(decode(d), Ok(Packet::Hello { .. }))).is_some());
        assert!(shared.peer.get().is_none());

        shared.stop.store(true, Ordering::Relaxed);
        h.join().unwrap();
    }

    #[test]
    fn sender_sends_queued_frames_to_the_peer_when_woken() {
        let pc = UdpLink::bind(0).unwrap();
        let phone = UdpLink::bind(0).unwrap();
        let shared = Arc::new(Shared::default());
        let SocketAddr::V4(pc_addr) = loopback(&pc) else {
            unreachable!()
        };
        shared.peer.set(pc_addr);
        let (mut cap, mut send) = sender(480, 8);
        let s = Arc::clone(&shared);
        let h = thread::spawn(move || run_sender(&phone, &mut send, &s));

        cap.push_samples(&[7; 480], 1_000);
        h.thread().unpark();
        let (d, _) = wait_for(&pc, |_, _| true).expect("no audio");
        let Ok(Packet::Audio { header, .. }) = decode(&d) else {
            panic!("not audio");
        };
        assert_eq!((header.seq, header.capture_time_us), (0, 1_000));

        let end = Instant::now() + Duration::from_secs(1);
        while shared.frames_sent.load(Ordering::Relaxed) < 1 && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(shared.frames_sent.load(Ordering::Relaxed), 1);
        shared.stop.store(true, Ordering::Relaxed);
        h.thread().unpark();
        h.join().unwrap();
    }

    #[test]
    fn sender_discards_frames_while_searching() {
        let phone = UdpLink::bind(0).unwrap();
        let shared = Arc::new(Shared::default());
        let (mut cap, mut send) = sender(480, 2);
        let s = Arc::clone(&shared);
        let h = thread::spawn(move || run_sender(&phone, &mut send, &s));
        // Far more frames than the ring holds: the sender keeps draining, so no overruns pile up.
        for _ in 0..20 {
            cap.push_samples(&[0; 480], 0);
            h.thread().unpark();
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(50));
        assert_eq!(shared.frames_sent.load(Ordering::Relaxed), 0);
        assert!(shared.overruns.load(Ordering::Relaxed) < 5);
        shared.stop.store(true, Ordering::Relaxed);
        h.thread().unpark();
        h.join().unwrap();
    }
}
