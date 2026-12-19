//! Who belongs to the home, who may see and control which shared application, and the decision on
//! every play request, administrator proof, re-authentication, lockout and revocation (spec
//! `docs/superpowers/specs/2026-12-19-game-streaming-design.md` §6, §6.6, §12.1, §14.5, §18.2).
//!
//! Pure logic: no clock, no I/O, no logging. Every time is a `u64` in microseconds on the shared
//! clock, passed in by the caller; randomness comes in through a nonce source.
//!
//! **The `pc_` convention.** Methods whose name starts with `pc_` are called only from the PC's own
//! UI (after Windows Hello where §6.6 asks for it), never from a network message handler. This is
//! how "roles only change on the PC" is kept (§6.4): no message a phone sends can reach them.

mod access;
mod admission;
mod app;
mod device;
mod error;
mod proof;
mod revoke;
mod rights;
mod session;
mod state;
pub mod timing;

pub use access::Access;
pub use admission::{Admitted, PcAnswer, PcNotice, PcPrompt, PlayAsk, PlayStep, RequestId, Sink};
pub use app::{AppCheck, AppId, AppIdentity};
pub use device::{AdminPublicKey, DeviceKey, DisplayName, Role};
pub use error::{AccessError, Refusal};
pub use proof::{
    AdminProof, Challenge, ChallengeId, Nonce, NonceSource, OsNonces, PROOF_DOMAIN,
    PROOF_MESSAGE_LEN, ProofPurpose, proof_message,
};
pub use revoke::{Actor, Forgotten, Introduced};
pub use rights::{AppGrants, InputPolicy, InputRights, ViewPolicy};
pub use session::{ReauthReason, Session, SessionId};
pub use state::{AccessState, DeviceRecord, GrantRecord, Revocation, STATE_VERSION, SharedApp};
