//! Transport: the phase-2 QUIC connection, its security primitives and the phase-1 UDP link.
//!
//! - [`identity`]: a device's self-signed certificate and key, and certificate fingerprints.
//! - [`verify`]: rustls verifiers that pin certificates by fingerprint (no CA, no names, no dates).
//! - [`window`]: the pairing window and its single-use, rotating token.
//! - [`trust`]: the PC's list of trusted phones and the shared state the verifier reads.
//! - [`config`]: QUIC/TLS settings for both roles (TLS 1.3 only, no 0-RTT, no resumption).
//! - [`congestion`]: Cubic with a 64 KiB window floor, so voice is never throttled, raised while
//!   video is open so video neither fills it nor is throttled below its pace.
//! - [`socket`]: the dual-stack UDP socket and the quinn endpoint on it.
//! - [`addr`]: which source addresses may connect (private, link-local, loopback).
//! - [`framing`]: the control stream's length-prefixed frames.
//! - [`server`]: the PC's QUIC server (pairing, sessions, Mic arbitration, clock pings).
//! - [`client`]: the phone's endpoint and session (pair, connect, clock pongs).
//! - [`candidates`]: the addresses the phone tries for a PC, best source first.
//! - [`race`]: happy eyeballs over those addresses (`PhoneEndpoint::connect` and `pair`).
//! - [`reconnect`]: when the phone tries again (backoff with jitter, give up after 30 min).
//! - [`scheduler`]: immediate send for gamepad/control/mic/speaker, paced video that never queues
//!   ahead of them.
//! - [`probe`]: the broadcast discovery probe and the PC's responder.
//! - `mdns` (feature `mdns`): the PC's mDNS advertisement.
//! - [`clock`]: the local monotonic microsecond clock both sides stamp datagrams with.
//! - [`legacy`]: the phase-1 plain UDP link and discovery (unencrypted; removed after phase 2).
//!
//! # Security
//!
//! Identity is the key: a peer is trusted only by the SHA-256 of its certificate DER, compared
//! in constant time. Keys and tokens are zeroized on drop and never appear in `Debug` output.
//! Nothing in this crate logs tokens, keys, fingerprints, addresses or names.

pub mod addr;
pub mod candidates;
pub mod client;
pub mod clock;
pub mod config;
pub mod congestion;
pub mod framing;
pub mod identity;
pub mod legacy;
#[cfg(feature = "mdns")]
pub mod mdns;
pub mod probe;
pub mod race;
pub mod reconnect;
pub mod scheduler;
pub mod server;
pub mod socket;
pub mod trust;
pub mod verify;
pub mod window;

pub use addr::is_private_source;
pub use candidates::{CandidateSet, MAX_CANDIDATES, Source};
pub use client::{
    ClientOptions, ConnectError, MicSendError, MicSender, PairOutcome, PcTarget, PhoneEndpoint,
    PhoneEvent, PhoneSession, SendError,
};
pub use clock::{Clock, monotonic_clock};
pub use config::{
    BASE_MAX_DATAGRAM, Congestion, SERVER_NAME, client_config, client_config_for, server_config,
    server_config_for, session_transport_config, transport_config,
};
pub use congestion::{FLOOR_WINDOW, FloorFactory, FloorHandle, floor_handle};
pub use framing::ControlStream;
pub use identity::{Identity, fingerprint};
pub use probe::{Prober, directed_broadcast, probe_interval, run_responder, run_responder_noting};
pub use race::STAGGER;
pub use reconnect::{Backoff, GIVE_UP_AFTER, Next};
pub use scheduler::{
    ScheduleError, Scheduler, SchedulerStats, Tier, VIDEO_ALLOWANCE, VIDEO_FLOOR_RTT, tier,
    video_floor,
};
pub use server::{MIC_RESERVE_TIMEOUT, MicSink, Server, ServerEvent, ServerOptions};
pub use socket::{bind_udp, make_endpoint};
pub use trust::{MAX_PHONES, TrustError, TrustList, TrustState, TrustedPhone};
pub use verify::{PinnedClients, PinnedServer};
pub use window::{MAX_FAILURES, PairingWindow, TokenCheck, WindowClosed, WindowTiming};

/// Errors of the transport layer.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("network error: {0}")]
    Io(#[from] std::io::Error),
    #[error("wire format error: {0}")]
    Wire(#[from] pcphonic_proto::WireError),
    #[error("secure connection error: {0}")]
    Tls(#[from] rustls::Error),
    /// The identity could not be generated, or its key and certificate are malformed or do not
    /// belong together. Carries no detail on purpose: nothing about the key may leak.
    #[error("the device identity is damaged or does not match its certificate")]
    Identity,
    /// Malformed JSON. Only the position is displayed (and the inner error is not exposed as a
    /// `source`): `serde_json` messages can quote the offending value, e.g. a device name.
    #[error("malformed JSON (line {}, column {})", .0.line(), .0.column())]
    Json(serde_json::Error),
    /// The TLS configuration cannot carry QUIC (no TLS 1.3 initial cipher suite).
    #[error("the secure connection settings are unusable")]
    QuicConfig,
    /// A malformed control frame: the session should close with a protocol error.
    #[error("control message error: {0}")]
    Control(#[from] pcphonic_proto::ControlError),
    /// The peer finished the control stream in the middle of a frame.
    #[error("the control stream ended mid-message")]
    ControlTruncated,
    /// Our sending half of the control stream is already finished or reset.
    #[error("the control stream is closed")]
    ControlClosed,
    /// Display omits the detail: a connection-closed reason is text chosen by the peer. The
    /// inner error stays reachable as `source()` for code that needs to classify it.
    #[error("control stream write failed")]
    StreamWrite(#[from] quinn::WriteError),
    /// Display omits the detail (see [`TransportError::StreamWrite`]).
    #[error("control stream read failed")]
    StreamRead(#[from] quinn::ReadError),
    /// The mDNS advertisement could not start or change. No detail: `mdns-sd` messages can
    /// quote names and addresses.
    #[error("the local network announcement failed")]
    Mdns,
}

impl From<serde_json::Error> for TransportError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}
