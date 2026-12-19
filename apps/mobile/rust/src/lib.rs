//! PCphonic phone engine, exposed to the Kotlin shell through UniFFI.
//!
//! Phase 2 (the default): pairing by QR, then an encrypted QUIC session with the paired PC that
//! survives the PC going away, network changes and the USB cable (see `net`). The phase-1 UDP
//! engine stays behind the developer switch `DevTransport::UdpLegacy` (`legacy`).
//!
//! - `api`: what Kotlin calls.
//! - `capture`: the AAudio callback and the stream; the callback runs the mute gate (`mute`)
//!   before the ring, and `micoff::set_capture` can switch the stream off and on.
//! - `mic`: opening and closing the capture as the PC asks.
//! - `micoff`: turning the capture off and on while the session stays (spec §6.6).
//! - `mute`: phone-side mute and voice level, applied in the capture callback.
//! - `sendloop`: the send thread (ring → Mic datagrams), `pool`: its buffers.
//! - `net`: the net thread (search, session, reconnection, diagnostics).
//! - `pairing`: identity, QR link and `pair_once`.
//!
//! Everything except the AAudio stream itself (`capture::android`, `target_os = "android"`)
//! builds and is tested on the host.

uniffi::setup_scaffolding!();

mod admin;
mod api;
mod capture;
mod clock;
mod legacy;
mod mic;
mod micoff;
pub mod mute;
mod net;
mod pairing;
mod pool;
mod sendloop;

#[cfg(test)]
mod tests;

pub use admin::{AdminProofError, AdminPurpose, admin_proof_message};
pub use api::{
    DevCongestion, DevTransport, Diagnostic, EngineConfig, EngineError, EngineState, EngineStats,
    Identity, InputPreset, InterfaceKind, LinkError, NetInterface, PairResult, PairingLink,
    TrustedPc, add_candidates, generate_identity, network_changed, pair_once, parse_pairing_link,
    screen_on, start, stats, stop,
};
