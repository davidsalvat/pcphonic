//! Phase-1 transport: a plain UDP link and LAN discovery.
//!
//! # Security
//!
//! Phase 1 is **unencrypted and unauthenticated by design**: it exists to measure latency on a
//! trusted home network. Phase 2 replaces this crate's `UdpLink` with QUIC datagrams (TLS 1.3,
//! pinned certificate, QR-code pairing) behind the same method names. Until then the only thing
//! exposed is one UDP socket bound to `0.0.0.0` (needed to be reachable on the LAN).
//!
//! Network data (addresses, device names, session ids) is never logged by this crate.

mod discovery;
mod udp;

pub use discovery::{find_pc, find_pc_at, reply_to_hello};
pub use udp::UdpLink;

/// Errors of the transport layer.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("network error: {0}")]
    Io(#[from] std::io::Error),
    #[error("wire format error: {0}")]
    Wire(#[from] pcphonic_proto::WireError),
}
