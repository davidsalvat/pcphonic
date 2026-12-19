//! Errors and refusals. Messages carry no data (no keys, names or paths).

/// Why a call failed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AccessError {
    /// The device is not paired with this PC (or was forgotten).
    #[error("unknown device")]
    UnknownDevice,
    /// The device is already paired.
    #[error("device already paired")]
    AlreadyPaired,
    /// The device was forgotten; only a new QR pairing on the PC brings it back.
    #[error("device was forgotten")]
    Revoked,
    /// The device's role does not allow this.
    #[error("wrong role for this action")]
    WrongRole,
    /// The device is not an administrator.
    #[error("not an administrator")]
    NotAdministrator,
    /// The administrator public key is not a P-256 SubjectPublicKeyInfo.
    #[error("invalid administrator public key")]
    InvalidPublicKey,
    /// The application is not shared.
    #[error("unknown application")]
    UnknownApp,
    /// No outstanding challenge matches.
    #[error("unknown challenge")]
    UnknownChallenge,
    /// The challenge was answered too late.
    #[error("challenge expired")]
    ChallengeExpired,
    /// The signature does not verify.
    #[error("bad signature")]
    BadSignature,
    /// Too many failed proofs; the PC must confirm the device again.
    #[error("locked out")]
    LockedOut,
    /// A new proof is due before more input is accepted.
    #[error("re-authentication required")]
    ReauthRequired,
    /// No pending request matches.
    #[error("unknown request")]
    UnknownRequest,
    /// No live session matches.
    #[error("unknown session")]
    UnknownSession,
    /// The saved state was written by another version.
    #[error("unsupported saved state version")]
    UnsupportedStateVersion(u32),
    /// The operating system could not provide random bytes.
    #[error("no randomness available")]
    Randomness,
    /// The play request is refused.
    #[error("refused")]
    Refused(Refusal),
}

/// Why a play request is refused. The last six map to the reasons of spec §7.4 (`not_admin`,
/// `busy`, `asked_and_denied`, `timeout`); the protocol workstream does the mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Only phones start sessions; screens and cars never do (§14.5).
    NotAPhone,
    /// The target screen is not a paired screen or car.
    UnknownScreen,
    /// The view policy is "No".
    ViewNotAllowed,
    /// Input asked by a phone that is not an administrator.
    NotAdmin,
    /// Another session holds input (one input session per PC).
    Busy,
    /// Input asked by an administrator whose proofs are locked.
    LockedOut,
    /// The PC answered "No".
    AskedAndDenied,
    /// Nobody answered on the PC in time.
    Timeout,
}
