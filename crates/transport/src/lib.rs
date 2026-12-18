//! Transport: the phase-2 security primitives and the phase-1 UDP link.
//!
//! - [`identity`]: a device's self-signed certificate and key, and certificate fingerprints.
//! - [`verify`]: rustls verifiers that pin certificates by fingerprint (no CA, no names, no dates).
//! - [`window`]: the pairing window and its single-use, rotating token.
//! - [`trust`]: the PC's list of trusted phones and the shared state the verifier reads.
//! - [`legacy`]: the phase-1 plain UDP link and discovery (unencrypted; removed after phase 2).
//!
//! # Security
//!
//! Identity is the key: a peer is trusted only by the SHA-256 of its certificate DER, compared
//! in constant time. Keys and tokens are zeroized on drop and never appear in `Debug` output.
//! Nothing in this crate logs tokens, keys, fingerprints, addresses or names.

pub mod identity;
pub mod legacy;
pub mod trust;
pub mod verify;
pub mod window;

pub use identity::{Identity, fingerprint};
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
}

impl From<serde_json::Error> for TransportError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}
