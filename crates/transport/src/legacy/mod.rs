//! Phase-1 transport: a plain UDP link and LAN discovery.
//!
//! # Security
//!
//! Phase 1 is **unencrypted and unauthenticated by design**: it exists to measure latency on a
//! trusted home network. Phase 2 replaces it with QUIC (TLS 1.3, pinned certificates, QR-code
//! pairing); this module is deleted once the apps no longer use it. The only thing it exposes is
//! one UDP socket bound to `0.0.0.0` (needed to be reachable on the LAN).
//!
//! Network data (addresses, device names, session ids) is never logged by this module.

mod discovery;
mod udp;

pub use discovery::{find_pc, find_pc_at, reply_to_hello};
pub use udp::UdpLink;
