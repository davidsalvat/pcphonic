//! The API Kotlin sees (through UniFFI).
//!
//! Engine lifecycle: `start`, `stop`, `stats`, plus `add_candidates`, `network_changed` and
//! `screen_on` for the running engine. Pairing, outside the engine: `generate_identity`,
//! `parse_pairing_link`, `pair_once`.
//!
//! One global engine lives in a `Mutex<Option<Running>>` that these functions touch, each for a
//! moment; `start`/`stop` additionally serialise on a separate lifecycle lock so the slow parts
//! (opening the microphone, joining threads) never block `stats`. The audio callback touches
//! neither.
//!
//! Secrets: the identity key arrives from Kotlin as plain bytes (Kotlin keeps it wrapped by
//! the Keystore); Rust moves it into a zeroize-on-drop buffer at once, and wipes it when the
//! engine (or `pair_once`) ends. No `Debug` output shows keys, fingerprints, tokens, links,
//! addresses or names.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Mutex, MutexGuard, PoisonError};

use pcphonic_proto::wire::{DEFAULT_PORT, MAX_FRAME_SAMPLES};
use pcphonic_proto::{Majors, PairingInfo};
use pcphonic_transport::Congestion;
use pcphonic_transport::Identity as TransportIdentity;

use crate::legacy::LegacyEngine;
use crate::mic::CaptureMic;
use crate::net::{Cmd, Iface, PcInfo, QuicEngine, QuicParams, Timing};
use crate::pairing::{self, MAX_DEVICE_NAME, PAIR_TIMEOUT};

/// Microphone processing requested from Android.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum InputPreset {
    /// Echo cancellation, noise suppression and gain control by the phone (the default).
    VoiceCommunication,
    /// Raw microphone, no processing (developer menu, listening test).
    Unprocessed,
    /// Speech-recognition tuning: no echo cancellation or noise suppression, little or no gain
    /// control. The listening test's fallback when the phone does not support `Unprocessed`.
    VoiceRecognition,
}

/// The phone's own certificate and private key (Kotlin stores them wrapped by the Keystore).
/// Not `Clone` (outside tests): a clone would copy the key into a buffer nobody wipes.
#[derive(PartialEq, Eq, uniffi::Record)]
#[cfg_attr(test, derive(Clone))]
pub struct Identity {
    /// PKCS#8 DER. Secret.
    pub key_pkcs8: Vec<u8>,
    pub cert_der: Vec<u8>,
}

/// `Debug` shows nothing of the key or certificate.
impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity").finish_non_exhaustive()
    }
}

/// A scanned pairing code. `raw` (which carries the single-use token) goes back to
/// [`pair_once`] unchanged; Kotlin only looks at `pc_id`.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct PairingLink {
    pub pc_id: String,
    pub raw: String,
}

impl fmt::Debug for PairingLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingLink").finish_non_exhaustive()
    }
}

/// Why a scanned link cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum LinkError {
    /// Not a PCphonic pairing code (another link, or a damaged code).
    #[error("not a PCphonic pairing code")]
    NotOurs,
    /// A code from a newer PC app: update this app.
    #[error("the code comes from a newer version")]
    UpdatePhone,
}

/// Kind of a phone network interface, as Kotlin classifies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum InterfaceKind {
    Wifi,
    /// USB tethering (`rndis*`, `ncm*`, `usb*`).
    Tether,
    Other,
}

/// One network interface of the phone.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct NetInterface {
    pub name: String,
    /// Textual IP address.
    pub address: String,
    pub prefix_len: u8,
    pub kind: InterfaceKind,
}

impl fmt::Debug for NetInterface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetInterface")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// A paired PC, as Kotlin stores it.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct TrustedPc {
    /// SHA-256 of the PC's certificate (32 bytes).
    pub fp: Vec<u8>,
    pub pc_id: String,
    /// Shown to the user; never logged.
    pub name: String,
    pub port: u16,
    /// Last known textual IP addresses.
    pub addrs: Vec<String>,
    /// The PC's connection majors, when known (empty otherwise).
    pub majors: Vec<u8>,
}

impl fmt::Debug for TrustedPc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustedPc")
            .field("addrs", &self.addrs.len())
            .field("majors", &self.majors)
            .finish_non_exhaustive()
    }
}

/// What the troubleshooting checks found (spec §5.3, §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Diagnostic {
    PhoneNotOnWifi,
    DifferentNetworks,
    RouterIsolation,
    ChargeOnlyCable,
}

/// Outcome of [`pair_once`].
#[derive(Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PairResult {
    Paired {
        pc: TrustedPc,
    },
    /// The code expired: scan the new one.
    Expired,
    /// The code was already used (or pairing closed on the PC).
    Used,
    /// The link is not a PCphonic code.
    NotOurs,
    UpdatePc,
    UpdatePhone,
    UpdateNeeded,
    /// The PC could not be reached; `diagnostic` says why when the phone can tell.
    Unreachable {
        diagnostic: Option<Diagnostic>,
    },
    /// The stored phone identity is damaged: generate a new one and pair again.
    IdentityDamaged,
}

impl fmt::Debug for PairResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Paired { pc } => f.debug_struct("Paired").field("pc", pc).finish(),
            Self::Expired => f.write_str("Expired"),
            Self::Used => f.write_str("Used"),
            Self::NotOurs => f.write_str("NotOurs"),
            Self::UpdatePc => f.write_str("UpdatePc"),
            Self::UpdatePhone => f.write_str("UpdatePhone"),
            Self::UpdateNeeded => f.write_str("UpdateNeeded"),
            Self::IdentityDamaged => f.write_str("IdentityDamaged"),
            Self::Unreachable { diagnostic } => f
                .debug_struct("Unreachable")
                .field("diagnostic", diagnostic)
                .finish(),
        }
    }
}

/// Developer menu: which transport carries the audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DevTransport {
    /// Phase 2: QUIC, paired and encrypted (the default).
    Quic,
    /// Phase 1: plain UDP, no pairing, unencrypted (A/B comparison only).
    UdpLegacy,
}

/// Developer menu: the Mic sender's congestion controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DevCongestion {
    /// Cubic with a 64 KiB floor (the default).
    Floor,
    /// quinn's default Cubic.
    Default,
}

/// What Kotlin passes to [`start`].
/// Not `Clone` (outside tests, it carries the identity key); `Debug` shows no name or key.
#[derive(PartialEq, Eq, uniffi::Record)]
#[cfg_attr(test, derive(Clone))]
pub struct EngineConfig {
    pub input_preset: InputPreset,
    /// Frame length in milliseconds. Only 10.
    pub frame_ms: u8,
    /// `Build.MANUFACTURER + " " + Build.MODEL`, shown on the computer only. Truncated to 64
    /// bytes on a character boundary (32 with `UdpLegacy`).
    pub device_name: String,
    pub identity: Identity,
    /// The paired PC. `None` is valid only with `UdpLegacy`.
    pub pc: Option<TrustedPc>,
    pub interfaces: Vec<NetInterface>,
    pub dev_transport: DevTransport,
    pub dev_congestion: DevCongestion,
}

impl fmt::Debug for EngineConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EngineConfig")
            .field("input_preset", &self.input_preset)
            .field("frame_ms", &self.frame_ms)
            .field("pc", &self.pc.is_some())
            .field("interfaces", &self.interfaces.len())
            .field("dev_transport", &self.dev_transport)
            .field("dev_congestion", &self.dev_congestion)
            .finish_non_exhaustive()
    }
}

/// Coarse state for the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EngineState {
    Stopped,
    /// Looking for the PC (not found yet since `start`).
    Searching,
    /// Connected; waiting for the PC to accept the microphone.
    Connecting,
    Streaming,
    /// The PC went away; searching again quietly (capture off after 5 s).
    PcAway,
    /// Another phone is sending its voice to this PC (or the PC closed the microphone);
    /// connected and waiting for the PC to offer it again.
    Busy,
    /// The PC no longer trusts this phone: pair again. The search has stopped.
    Forgotten,
    /// The PC's app is older: update it. The search has stopped.
    UpdatePc,
    /// This app is older: update it. The search has stopped.
    UpdatePhone,
    /// The versions do not match: update both. The search has stopped.
    UpdateNeeded,
    /// Searched 30 minutes without finding the PC. The search has stopped.
    GaveUp,
    /// The microphone stopped working (e.g. its device disappeared); call `stop` then `start`.
    Failed,
}

/// Snapshot returned by [`stats`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EngineStats {
    pub state: EngineState,
    pub frames_sent: u64,
    /// Frames lost because the send thread fell behind the microphone.
    pub overruns: u64,
    /// Whether Android granted exclusive access to the microphone (lower latency).
    pub exclusive_granted: bool,
    /// Samples per microphone burst chosen by Android (0 when unknown).
    pub burst_frames: u32,
    /// Bursts timed by the fallback (callback time) instead of an AAudio timestamp.
    pub timestamp_fallbacks: u64,
    /// The PC's current addresses (refreshed by the PC): Kotlin persists them.
    pub pc_addresses: Vec<String>,
    pub pc_port: u16,
    /// Why the PC cannot be found, after 10 s of searching (or a silent cable).
    pub diagnostic: Option<Diagnostic>,
    /// QUIC's round-trip estimate (Advanced view only).
    pub rtt_us: u64,
    /// Whether the session runs over the USB cable.
    pub cable: bool,
    /// Sensor-event datagrams sent (each event goes out up to three times; Advanced view only).
    pub event_datagrams: u64,
    /// Sensor events dropped unsent: too many waiting, no connection, or a PC too old to take
    /// them (Advanced view only).
    pub events_unsent: u64,
}

/// Errors returned to Kotlin.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum EngineError {
    #[error("the engine is already running")]
    AlreadyRunning,
    /// `frame_ms` is not 10 (20 ms frames are deferred to phase 3, with Opus), no PC with
    /// `Quic`, or a damaged PC record.
    #[error("invalid configuration")]
    InvalidConfig,
    /// This phone's identity (key or certificate) cannot be read: the PC still trusts the phone,
    /// but a new identity, and so a new scan, is needed.
    #[error("the phone's identity is damaged")]
    IdentityDamaged,
    #[error("microphone error: {0}")]
    Audio(String),
    #[error("network error: {0}")]
    Network(String),
}

enum Running {
    Legacy(Box<LegacyEngine>),
    Quic(QuicEngine),
}

impl Running {
    fn state(&self) -> EngineState {
        match self {
            Self::Legacy(e) => e.state(),
            Self::Quic(e) => e.state(),
        }
    }

    fn stats(&self) -> EngineStats {
        match self {
            Self::Legacy(e) => {
                let s = e.stats();
                EngineStats {
                    state: s.state,
                    frames_sent: s.frames_sent,
                    overruns: s.overruns,
                    exclusive_granted: s.exclusive_granted,
                    burst_frames: s.burst_frames,
                    timestamp_fallbacks: s.timestamp_fallbacks,
                    ..stopped_stats()
                }
            }
            Self::Quic(e) => e.stats(),
        }
    }

    fn shutdown(self) {
        match self {
            Self::Legacy(e) => e.shutdown(),
            Self::Quic(e) => e.shutdown(),
        }
    }
}

/// The running engine. Held only for a moment (to read stats, send a command, store or take
/// the engine), never while the microphone opens or the threads shut down.
static ENGINE: Mutex<Option<Running>> = Mutex::new(None);
/// Serialises `start` and `stop` so a quick stop-then-start never runs two engines at once.
/// `stats` never takes it.
static LIFECYCLE: Mutex<()> = Mutex::new(());

fn engine() -> MutexGuard<'static, Option<Running>> {
    // A panic while holding the lock leaves a consistent `Option`; keep going.
    ENGINE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lifecycle() -> MutexGuard<'static, ()> {
    LIFECYCLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Samples per frame for `frame_ms` (only 10 ms).
fn frame_len(frame_ms: u8) -> Result<usize, EngineError> {
    match frame_ms {
        10 => Ok(MAX_FRAME_SAMPLES),
        _ => Err(EngineError::InvalidConfig),
    }
}

/// Longest prefix of `name` of at most `max` bytes that ends on a character boundary.
pub fn truncate_name(name: &str, max: usize) -> &str {
    if name.len() <= max {
        return name;
    }
    let mut end = max;
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

fn stopped_stats() -> EngineStats {
    EngineStats {
        state: EngineState::Stopped,
        frames_sent: 0,
        overruns: 0,
        exclusive_granted: false,
        burst_frames: 0,
        timestamp_fallbacks: 0,
        pc_addresses: Vec::new(),
        pc_port: 0,
        diagnostic: None,
        rtt_us: 0,
        cable: false,
        event_datagrams: 0,
        events_unsent: 0,
    }
}

/// Kotlin's interface list; entries with an unreadable address are skipped.
pub(crate) fn parse_interfaces(list: &[NetInterface]) -> Vec<Iface> {
    list.iter()
        .filter_map(|i| {
            Some(Iface {
                ip: i.address.parse().ok()?,
                prefix_len: i.prefix_len,
                kind: i.kind,
            })
        })
        .collect()
}

/// The stored PC record, checked. Unreadable addresses are skipped.
fn pc_info(pc: &TrustedPc) -> Result<PcInfo, EngineError> {
    let fp: [u8; 32] = pc
        .fp
        .as_slice()
        .try_into()
        .map_err(|_| EngineError::InvalidConfig)?;
    Ok(PcInfo {
        fp,
        port: pc.port,
        addrs: pc
            .addrs
            .iter()
            .filter_map(|a| a.parse::<IpAddr>().ok())
            .collect(),
        majors: Majors::new(&pc.majors),
    })
}

fn identity(id: Identity) -> Result<TransportIdentity, EngineError> {
    // `from_parts` moves the key into a zeroize-on-drop buffer at once.
    TransportIdentity::from_parts(id.key_pkcs8, id.cert_der)
        .map_err(|_| EngineError::IdentityDamaged)
}

#[cfg(target_os = "android")]
fn init_logging() {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("pcphonic"),
    );
}

#[cfg(not(target_os = "android"))]
fn init_logging() {}

/// Starts the engine. With `Quic` (the default) it connects to the paired PC and opens the
/// microphone once the PC accepts it; it keeps searching quietly whenever the PC is away.
/// Fails with `AlreadyRunning` if it is running.
#[uniffi::export]
pub fn start(config: EngineConfig) -> Result<(), EngineError> {
    start_with(
        config,
        SocketAddr::from((Ipv4Addr::BROADCAST, DEFAULT_PORT)),
        Timing::PRODUCTION,
    )
}

/// [`start`] with an explicit phase-1 discovery target and timings (tests).
fn start_with(
    config: EngineConfig,
    legacy_target: SocketAddr,
    timing: Timing,
) -> Result<(), EngineError> {
    init_logging();
    // First of all, move the key into a buffer that is wiped on drop (also on early returns).
    let id = identity(config.identity);
    let frame_len = frame_len(config.frame_ms)?;
    if config.dev_transport == DevTransport::Quic && config.pc.is_none() {
        return Err(EngineError::InvalidConfig);
    }
    let _lifecycle = lifecycle();
    let failed = {
        let mut slot = engine();
        match slot.as_ref() {
            Some(running) if running.state() != EngineState::Failed => {
                return Err(EngineError::AlreadyRunning);
            }
            _ => slot.take(),
        }
    };
    // A failed engine is torn down (outside the engine lock) so the user can simply try again.
    if let Some(failed) = failed {
        failed.shutdown();
    }
    // A started session starts unmuted (spec §6.4); reconnections within it keep the mute.
    crate::mute::MUTE.set(false);
    let running = match (config.dev_transport, &config.pc) {
        (DevTransport::Quic, Some(pc)) => {
            let preset = config.input_preset;
            let params = QuicParams {
                identity: id?,
                device_name: truncate_name(&config.device_name, MAX_DEVICE_NAME).to_owned(),
                pc: pc_info(pc)?,
                interfaces: parse_interfaces(&config.interfaces),
                congestion: match config.dev_congestion {
                    DevCongestion::Floor => Congestion::Floor,
                    DevCongestion::Default => Congestion::Default,
                },
                timing,
                frame_len,
            };
            Running::Quic(QuicEngine::start(params, |w| {
                Box::new(crate::micoff::SwitchedMic::new(
                    Box::new(CaptureMic::new(preset, w)),
                    &crate::micoff::CAPTURE,
                ))
            })?)
        }
        (DevTransport::Quic, None) => return Err(EngineError::InvalidConfig),
        (DevTransport::UdpLegacy, _) => Running::Legacy(Box::new(LegacyEngine::start(
            config.input_preset,
            frame_len,
            &config.device_name,
            legacy_target,
        )?)),
    };
    *engine() = Some(running);
    Ok(())
}

/// Stops the engine: tells the PC (best effort), closes the microphone and joins the threads.
/// Does nothing when not running. `stats()` already reports `Stopped` while this runs.
#[uniffi::export]
pub fn stop() {
    let _lifecycle = lifecycle();
    // Take the engine out and release the engine lock before the slow part.
    let running = engine().take();
    if let Some(e) = running {
        e.shutdown();
    }
}

/// Current state and counters. Cheap; Kotlin polls it a few times per second.
#[uniffi::export]
pub fn stats() -> EngineStats {
    match engine().as_ref() {
        Some(e) => e.stats(),
        None => stopped_stats(),
    }
}

fn command(cmd: Cmd) {
    if let Some(Running::Quic(e)) = engine().as_ref() {
        e.command(cmd);
    }
}

/// Addresses mDNS (Android `NsdManager`) found for the paired PC, as `ip:port` or `[ip]:port`
/// text; unreadable ones are skipped. Ignored when the engine is not running.
#[uniffi::export]
pub fn add_candidates(addrs: Vec<String>) {
    let addrs: Vec<SocketAddr> = addrs.iter().filter_map(|a| a.parse().ok()).collect();
    if !addrs.is_empty() {
        command(Cmd::AddCandidates(addrs));
    }
}

/// The phone's networks changed (wifi joined or left, cable plugged): the engine moves its
/// connection to the new path and searches at once if needed.
#[uniffi::export]
pub fn network_changed(interfaces: Vec<NetInterface>) {
    command(Cmd::NetworkChanged(parse_interfaces(&interfaces)));
}

/// The screen turned on: if searching, try again now.
#[uniffi::export]
pub fn screen_on() {
    command(Cmd::ScreenOn);
}

/// A phone sensor event (spec §8 3b.1): `kind` a MicEvent kind (0 proximity, 1 posture,
/// 2 handling, 3 own vibration), `value` its value, `time_us` when it happened on the engine
/// clock (`CLOCK_MONOTONIC`, µs). Queued for the send thread, which sends it before the next
/// Mic frame and twice more after it, only to a PC that takes events. Low rate (on change);
/// never blocks for long. Ignored when the QUIC engine is not running.
#[uniffi::export]
pub fn sensor_event(kind: u8, value: i16, time_us: u64) {
    if let Some(Running::Quic(e)) = engine().as_ref() {
        // A full queue is counted in `events_unsent`; Kotlin has nothing to do about it.
        let _ = e.sensor_event(kind, value, time_us);
    }
}

/// Mutes or unmutes the microphone on the phone (10 ms ramp; silence keeps flowing to the PC).
/// Cheap, never blocks; kept across reconnections, reset to unmuted by `start`.
#[uniffi::export]
pub fn set_muted(muted: bool) {
    crate::mute::MUTE.set(muted);
}

/// The voice level since the last call, 0..1 (peak of what is sent; 0 while muted or stopped).
/// Cheap, lock-free; the UI polls it at 15 Hz.
#[uniffi::export]
pub fn voice_level() -> f32 {
    crate::mute::LEVEL.take()
}

/// Makes `engine` the running engine, as `start` would (host tests).
#[cfg(test)]
pub(crate) fn install_for_test(engine: QuicEngine) {
    *self::engine() = Some(Running::Quic(engine));
}

/// A fresh identity for this phone (ECDSA P-256, self-signed). Kotlin stores it wrapped by the
/// Keystore and passes it to `pair_once` and `start`.
#[uniffi::export]
pub fn generate_identity() -> Result<Identity, EngineError> {
    let id = TransportIdentity::generate().map_err(|_| EngineError::InvalidConfig)?;
    Ok(Identity {
        key_pkcs8: id.key_pkcs8().to_vec(),
        cert_der: id.cert_der().to_vec(),
    })
}

/// Reads a scanned QR or opened App Link.
#[uniffi::export]
pub fn parse_pairing_link(uri: String) -> Result<PairingLink, LinkError> {
    pairing::parse_link(&uri).map(|(_, link)| link)
}

/// Pairs with the PC of `link` (blocking, at most 10 s; run it off the main thread).
/// `device_name` is shown on the PC (truncated to 64 bytes); `interfaces` help find the PC and
/// explain a failure.
#[uniffi::export]
pub fn pair_once(
    identity: Identity,
    link: PairingLink,
    device_name: String,
    interfaces: Vec<NetInterface>,
) -> PairResult {
    init_logging();
    let info: PairingInfo = match pairing::parse_link(&link.raw) {
        Ok((info, _)) => info,
        Err(LinkError::NotOurs) => return PairResult::NotOurs,
        Err(LinkError::UpdatePhone) => return PairResult::UpdatePhone,
    };
    let Ok(id) = self::identity(identity) else {
        return PairResult::IdentityDamaged;
    };
    pairing::pair_blocking(
        id,
        &info,
        &device_name,
        &parse_interfaces(&interfaces),
        PAIR_TIMEOUT,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn config(frame_ms: u8, dev_transport: DevTransport) -> EngineConfig {
        EngineConfig {
            input_preset: InputPreset::VoiceCommunication,
            frame_ms,
            device_name: "Test phone".into(),
            identity: Identity {
                key_pkcs8: vec![],
                cert_der: vec![],
            },
            pc: None,
            interfaces: vec![],
            dev_transport,
            dev_congestion: DevCongestion::Floor,
        }
    }

    /// A loopback port nobody listens on, so discovery never succeeds.
    fn nowhere() -> SocketAddr {
        let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        s.local_addr().unwrap()
    }

    #[test]
    fn rejects_frame_ms_other_than_10() {
        assert_eq!(frame_len(10).unwrap(), 480);
        for ms in [0u8, 5, 20, 40, 255] {
            assert!(
                matches!(frame_len(ms), Err(EngineError::InvalidConfig)),
                "{ms}"
            );
            assert!(matches!(
                start_with(
                    config(ms, DevTransport::UdpLegacy),
                    nowhere(),
                    Timing::PRODUCTION
                ),
                Err(EngineError::InvalidConfig)
            ));
        }
    }

    #[test]
    fn quic_needs_a_pc_and_a_valid_identity() {
        let c = config(10, DevTransport::Quic);
        assert!(matches!(
            start_with(c.clone(), nowhere(), Timing::PRODUCTION),
            Err(EngineError::InvalidConfig)
        ));
        let mut with_pc = c;
        with_pc.pc = Some(TrustedPc {
            fp: vec![1; 32],
            pc_id: String::new(),
            name: String::new(),
            port: 1,
            addrs: vec![],
            majors: vec![],
        });
        // Empty identity bytes: this phone's identity is damaged, not the PC record.
        assert!(matches!(
            start_with(with_pc.clone(), nowhere(), Timing::PRODUCTION),
            Err(EngineError::IdentityDamaged)
        ));
        // A sound identity with a damaged PC record: the record is the problem.
        let mut bad_pc = with_pc;
        bad_pc.identity = generate_identity().unwrap();
        if let Some(pc) = bad_pc.pc.as_mut() {
            pc.fp = vec![1; 31];
        }
        assert!(matches!(
            start_with(bad_pc, nowhere(), Timing::PRODUCTION),
            Err(EngineError::InvalidConfig)
        ));
        assert_eq!(stats().state, EngineState::Stopped);
    }

    #[test]
    fn long_name_is_truncated_to_32_bytes_on_char_boundary() {
        assert_eq!(truncate_name("Xiaomi 14T Pro", 32), "Xiaomi 14T Pro");
        // 31 ASCII bytes, then a 2-byte 'ñ' straddling the 32-byte limit.
        let name = format!("{}ñabc", "a".repeat(31));
        let cut = truncate_name(&name, 32);
        assert_eq!(cut, "a".repeat(31));
        let exact = "b".repeat(32);
        assert_eq!(truncate_name(&format!("{exact}xyz"), 32), exact);
        assert_eq!(truncate_name("", 32), "");
    }

    #[test]
    fn device_name_truncated_to_64_bytes_on_char_boundary() {
        assert_eq!(MAX_DEVICE_NAME, 64);
        let name = format!("{}€xyz", "m".repeat(62)); // '€' is 3 bytes: 62..65
        assert_eq!(truncate_name(&name, MAX_DEVICE_NAME), "m".repeat(62));
        let exact = "n".repeat(64);
        assert_eq!(
            truncate_name(&format!("{exact}tail"), MAX_DEVICE_NAME),
            exact
        );
    }

    #[test]
    fn udp_legacy_still_starts_without_pc() {
        // A computer that never answers: discovery rounds run their full 500 ms.
        let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let target = silent.local_addr().unwrap();
        let c = config(10, DevTransport::UdpLegacy);
        start_with(c.clone(), target, Timing::PRODUCTION).unwrap();
        assert!(matches!(
            start_with(c.clone(), target, Timing::PRODUCTION),
            Err(EngineError::AlreadyRunning)
        ));
        assert_eq!(stats().state, EngineState::Searching);
        // Commands for the QUIC engine are ignored.
        screen_on();
        stop();
        assert_eq!(stats().state, EngineState::Stopped);
        // Stopping twice is harmless, and the engine can start again.
        stop();
        start_with(c, target, Timing::PRODUCTION).unwrap();
        // stats() never waits for a stop in progress (which can take a discovery round).
        let stopper = std::thread::spawn(stop);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let t = std::time::Instant::now();
        let _ = stats();
        assert!(
            t.elapsed() < std::time::Duration::from_millis(50),
            "{:?}",
            t.elapsed()
        );
        stopper.join().unwrap();
        assert_eq!(stats().state, EngineState::Stopped);
        drop(silent);
    }

    #[test]
    fn start_unmutes_and_a_second_start_does_not() {
        let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let target = silent.local_addr().unwrap();
        let c = config(10, DevTransport::UdpLegacy);
        set_muted(true);
        start_with(c.clone(), target, Timing::PRODUCTION).unwrap();
        assert!(
            !crate::mute::MUTE.is_muted(),
            "a started session is unmuted"
        );
        set_muted(true);
        assert!(start_with(c, target, Timing::PRODUCTION).is_err());
        assert!(
            crate::mute::MUTE.is_muted(),
            "a refused start keeps the mute"
        );
        // The host microphone produces no audio: no voice.
        assert_eq!(voice_level(), 0.0);
        stop();
        set_muted(false);
    }

    #[test]
    fn debug_hides_secrets() {
        let id = Identity {
            key_pkcs8: vec![0xAB; 8],
            cert_der: vec![0xCD; 8],
        };
        let s = format!("{id:?}");
        assert!(
            !s.contains("171") && !s.contains("ab") && !s.contains("205"),
            "{s}"
        );
        let pc = TrustedPc {
            fp: vec![0xEE; 32],
            pc_id: "abcdefghijklm".into(),
            name: "SECRET-PC".into(),
            port: 1,
            addrs: vec!["192.168.1.2".into()],
            majors: vec![2],
        };
        let s = format!("{:?}", PairResult::Paired { pc });
        assert!(
            !s.contains("SECRET") && !s.contains("192") && !s.contains("238"),
            "{s}"
        );
        let link = PairingLink {
            pc_id: "x".into(),
            raw: "https://pcphonic.app/p#TOKEN".into(),
        };
        assert!(!format!("{link:?}").contains("TOKEN"));
        let mut c = config(10, DevTransport::Quic);
        c.device_name = "SECRET-PHONE".into();
        c.identity.key_pkcs8 = vec![0xAB; 8];
        let s = format!("{c:?}");
        assert!(!s.contains("SECRET") && !s.contains("171"), "{s}");
    }
}
