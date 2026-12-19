//! Every timing rule of the access model, in microseconds on the shared clock.

/// A prompt on the PC that nobody answers counts as "No" after 30 s (§12.1 D2).
pub const PC_PROMPT_TIMEOUT_US: u64 = 30_000_000;
/// An administrator challenge must be answered within 60 s; the biometric prompt is on the phone.
pub const CHALLENGE_TTL_US: u64 = 60_000_000;
/// Away from home, a new proof after 10 min without input (§6.6).
pub const AWAY_IDLE_REAUTH_US: u64 = 600_000_000;
/// Away from home, a new proof every 60 min even with input (§6.6).
pub const AWAY_PERIODIC_REAUTH_US: u64 = 3_600_000_000;
/// Failed proofs in a row that lock a phone's input until it is confirmed on the PC (§6.6).
pub const MAX_FAILED_PROOFS: u8 = 5;
