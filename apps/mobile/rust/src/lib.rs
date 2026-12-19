//! PCphonic phone engine, exposed to the Kotlin shell through UniFFI.
//!
//! Phase 2 (the default): pairing by QR, then an encrypted QUIC session with the paired PC that
//! survives the PC going away, network changes and the USB cable (see `net`). The phase-1 UDP
//! engine stays behind the developer switch `DevTransport::UdpLegacy` (`legacy`).
//!
//! - `api`: what Kotlin calls.
//! - `capture`: the AAudio callback (unchanged from phase 1) and the stream.
//! - `mic`: opening and closing the capture as the PC asks.
//! - `sendloop`: the send thread (ring → Mic datagrams) and the pose thread, `pool`: their
//!   buffers.
//! - `pose`: motion readings → Pose samples (pure); `sensors_ndk`: the NDK motion sensors.
//! - `net`: the net thread (search, session, reconnection, diagnostics).
//! - `pairing`: identity, QR link and `pair_once`.
//!
//! Everything except the AAudio stream (`capture::android`) and the NDK sensors (`sensors_ndk`),
//! both `target_os = "android"`, builds and is tested on the host.

uniffi::setup_scaffolding!();

mod api;
mod capture;
mod clock;
mod legacy;
mod mic;
mod net;
mod pairing;
mod pool;
mod pose;
mod sendloop;
#[cfg(target_os = "android")]
mod sensors_ndk;

#[cfg(test)]
mod tests;

pub use api::{
    DevCongestion, DevTransport, Diagnostic, EngineConfig, EngineError, EngineState, EngineStats,
    Identity, InputPreset, InterfaceKind, LinkError, NetInterface, PairResult, PairingLink,
    TrustedPc, add_candidates, generate_identity, network_changed, pair_once, parse_pairing_link,
    screen_on, start, stats, stop,
};
