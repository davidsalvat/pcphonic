//! Administrator challenges and proofs (§6.6): the PC sends a fresh nonce, the phone signs a fixed
//! message with its biometric-locked Keystore key, the PC verifies it. Five failures in a row lock
//! the phone until it is confirmed again on the PC.

use std::fmt;

use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};

use crate::timing::{CHALLENGE_TTL_US, MAX_FAILED_PROOFS};
use crate::{Access, AccessError, DeviceKey};

/// A challenge's random bytes. Never logged.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Nonce(pub [u8; 32]);

impl fmt::Debug for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Nonce(..)")
    }
}

/// Where nonces come from: the OS in the app, a deterministic source in tests.
pub trait NonceSource {
    /// Fills `out` with 32 fresh random bytes.
    ///
    /// # Errors
    /// [`AccessError::Randomness`] when no randomness is available.
    fn fill(&mut self, out: &mut [u8; 32]) -> Result<(), AccessError>;
}

/// The operating system's CSPRNG.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsNonces;

impl NonceSource for OsNonces {
    fn fill(&mut self, out: &mut [u8; 32]) -> Result<(), AccessError> {
        getrandom::fill(out).map_err(|_| AccessError::Randomness)
    }
}

/// What a proof is for. Signed into the message, so a proof for one purpose never serves another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ProofPurpose {
    /// Starting a session (D2: with no one at the PC, or with input).
    StartSession = 1,
    /// The away-from-home re-proof during a session.
    Reauth = 2,
    /// Adding a TV or changing permissions from the phone.
    AdminAction = 3,
}

/// Identifies one outstanding challenge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChallengeId(pub u64);

/// A challenge sent to an administrator phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Challenge {
    /// Its id, echoed back with the signature.
    pub id: ChallengeId,
    /// The random bytes to sign.
    pub nonce: Nonce,
    /// What the proof is for.
    pub purpose: ProofPurpose,
    /// When it was issued; it lives [`CHALLENGE_TTL_US`].
    pub issued_us: u64,
}

/// Domain tag at the start of every signed proof message.
pub const PROOF_DOMAIN: &[u8; 24] = b"PCphonic admin proof v1\0";
/// Length of [`proof_message`]'s output.
pub const PROOF_MESSAGE_LEN: usize = 121;

/// The exact bytes the phone signs (ECDSA P-256 / SHA-256, ASN.1 DER, as Android Keystore
/// `SHA256withECDSA` produces): domain (0..24) ‖ PC key (24..56) ‖ phone key (56..88) ‖ purpose
/// (88) ‖ nonce (89..121). Binding the PC key stops a hostile PC from relaying a challenge to
/// another PC; binding the purpose stops a session proof being reused as an admin-action proof.
#[must_use]
pub fn proof_message(
    pc: &DeviceKey,
    phone: &DeviceKey,
    purpose: ProofPurpose,
    nonce: &Nonce,
) -> [u8; PROOF_MESSAGE_LEN] {
    let mut m = [0u8; PROOF_MESSAGE_LEN];
    m[0..24].copy_from_slice(PROOF_DOMAIN);
    m[24..56].copy_from_slice(&pc.0);
    m[56..88].copy_from_slice(&phone.0);
    m[88] = purpose as u8;
    m[89..121].copy_from_slice(&nonce.0);
    m
}

/// Evidence that an administrator phone just proved its owner is present. Not `Clone`: one proof,
/// one action.
///
/// ```compile_fail
/// fn needs_clone<T: Clone>() {}
/// needs_clone::<pcphonic_access::AdminProof>();
/// ```
#[derive(Debug)]
pub struct AdminProof {
    device: DeviceKey,
}

impl AdminProof {
    /// The administrator phone that gave the proof.
    #[must_use]
    pub fn device(&self) -> DeviceKey {
        self.device
    }
}

/// A challenge waiting for its signature.
#[derive(Debug)]
pub(crate) struct Outstanding {
    pub(crate) device: DeviceKey,
    pub(crate) challenge: Challenge,
}

impl Access {
    /// Issues a challenge to an unlocked administrator; it replaces any outstanding one of that
    /// device.
    pub(crate) fn issue_challenge(
        &mut self,
        device: DeviceKey,
        purpose: ProofPurpose,
        now_us: u64,
        rng: &mut dyn NonceSource,
    ) -> Result<Challenge, AccessError> {
        let record = self.device(&device).ok_or(AccessError::UnknownDevice)?;
        if record.admin_key.is_none() {
            return Err(AccessError::NotAdministrator);
        }
        if record.locked {
            return Err(AccessError::LockedOut);
        }
        let mut nonce = [0u8; 32];
        rng.fill(&mut nonce)?;
        self.drop_challenge_of(&device);
        let rt = &mut self.runtime;
        rt.next_challenge = rt.next_challenge.wrapping_add(1);
        let challenge = Challenge {
            id: ChallengeId(rt.next_challenge),
            nonce: Nonce(nonce),
            purpose,
            issued_us: now_us,
        };
        rt.challenges.push(Outstanding { device, challenge });
        Ok(challenge)
    }

    pub(crate) fn drop_challenge_of(&mut self, device: &DeviceKey) {
        self.runtime.challenges.retain(|o| o.device != *device);
    }

    pub(crate) fn drop_challenge(&mut self, device: &DeviceKey, id: ChallengeId) {
        self.runtime
            .challenges
            .retain(|o| !(o.device == *device && o.challenge.id == id));
    }

    /// Checks a signature against the outstanding challenge `(device, id, purpose)`. The challenge
    /// is used up whatever the outcome; a bad signature counts toward the lockout.
    pub(crate) fn verify_proof(
        &mut self,
        device: DeviceKey,
        id: ChallengeId,
        purpose: ProofPurpose,
        signature: &[u8],
        now_us: u64,
    ) -> Result<(), AccessError> {
        let index = self
            .runtime
            .challenges
            .iter()
            .position(|o| {
                o.device == device && o.challenge.id == id && o.challenge.purpose == purpose
            })
            .ok_or(AccessError::UnknownChallenge)?;
        let challenge = self.runtime.challenges.swap_remove(index).challenge;
        if now_us.saturating_sub(challenge.issued_us) >= CHALLENGE_TTL_US {
            return Err(AccessError::ChallengeExpired);
        }
        let pc = self.pc();
        let record = self.device_mut(&device)?;
        if record.locked {
            return Err(AccessError::LockedOut);
        }
        let key = record
            .admin_key
            .as_ref()
            .ok_or(AccessError::NotAdministrator)?;
        let message = proof_message(&pc, &device, purpose, &challenge.nonce);
        let verified = UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, key.point())
            .verify(&message, signature)
            .is_ok();
        if verified {
            record.failed_proofs = 0;
            return Ok(());
        }
        record.failed_proofs = record.failed_proofs.saturating_add(1);
        if record.failed_proofs >= MAX_FAILED_PROOFS {
            record.locked = true;
            return Err(AccessError::LockedOut);
        }
        Err(AccessError::BadSignature)
    }

    /// Starts an administrator action from the phone (adding a TV, changing a permission).
    ///
    /// # Errors
    /// [`AccessError::UnknownDevice`], [`AccessError::NotAdministrator`],
    /// [`AccessError::LockedOut`], [`AccessError::Randomness`].
    pub fn begin_admin_action(
        &mut self,
        device: DeviceKey,
        now_us: u64,
        rng: &mut dyn NonceSource,
    ) -> Result<Challenge, AccessError> {
        self.issue_challenge(device, ProofPurpose::AdminAction, now_us, rng)
    }

    /// Finishes an administrator action with the phone's signature.
    ///
    /// # Errors
    /// [`AccessError::UnknownChallenge`], [`AccessError::ChallengeExpired`],
    /// [`AccessError::BadSignature`], [`AccessError::LockedOut`] (also when this failure locks it).
    pub fn finish_admin_action(
        &mut self,
        device: DeviceKey,
        id: ChallengeId,
        signature: &[u8],
        now_us: u64,
    ) -> Result<AdminProof, AccessError> {
        self.verify_proof(device, id, ProofPurpose::AdminAction, signature, now_us)?;
        Ok(AdminProof { device })
    }

    /// Whether the device's input is locked after too many failed proofs.
    #[must_use]
    pub fn is_locked(&self, device: &DeviceKey) -> bool {
        self.device(device).is_some_and(|d| d.locked)
    }

    /// Unlocks a device; the app calls it after Windows Hello on the PC.
    ///
    /// # Errors
    /// [`AccessError::UnknownDevice`].
    pub fn pc_confirm_device(&mut self, device: DeviceKey) -> Result<(), AccessError> {
        let record = self.device_mut(&device)?;
        record.locked = false;
        record.failed_proofs = 0;
        Ok(())
    }
}
