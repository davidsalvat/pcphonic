//! The administrator proof (spec §6.6; WS1 `pcphonic_access::proof_message`).
//!
//! The phone signs exactly the 121 bytes the PC verifies. They are built here, by WS1's own
//! function, from the phone's *own* certificate and the PC fingerprint Kotlin pinned at pairing,
//! never from bytes the challenge carries. Kotlin then signs them with the biometric-locked
//! Android Keystore key (`AdminKey.kt`): ECDSA P-256 / SHA-256, ASN.1 DER.
//!
//! Nothing here logs; the message, nonce and fingerprints are never printed.

use pcphonic_access::{DeviceKey, Nonce, ProofPurpose, proof_message};
use pcphonic_proto::game_control::ProofPurpose as WirePurpose;
use pcphonic_transport::fingerprint;

/// What a proof is for. A purpose this build does not know is never signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AdminPurpose {
    /// Starting a game session with input.
    StartSession,
    /// The re-proof during a session away from home.
    Reauth,
    /// Adding a TV or changing permissions from the phone.
    AdminAction,
}

/// Why a proof message cannot be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum AdminProofError {
    /// The stored PC fingerprint is not 32 bytes.
    #[error("the PC key is not 32 bytes")]
    BadPcKey,
    /// The challenge's nonce is not 32 bytes.
    #[error("the challenge is not 32 bytes")]
    BadNonce,
}

impl From<AdminPurpose> for ProofPurpose {
    fn from(p: AdminPurpose) -> Self {
        match p {
            AdminPurpose::StartSession => Self::StartSession,
            AdminPurpose::Reauth => Self::Reauth,
            AdminPurpose::AdminAction => Self::AdminAction,
        }
    }
}

/// The purpose of a `ProofChallenge` from the wire, or `None` for one this build does not know
/// (it is refused, never signed). For the integration that answers challenges.
#[allow(dead_code)] // Used by the session integration (G1).
pub(crate) fn purpose_from_wire(p: WirePurpose) -> Option<AdminPurpose> {
    match p {
        WirePurpose::StartSession => Some(AdminPurpose::StartSession),
        WirePurpose::Reauth => Some(AdminPurpose::Reauth),
        WirePurpose::AdminAction => Some(AdminPurpose::AdminAction),
        WirePurpose::Other(_) => None,
    }
}

/// The 121 bytes to sign: WS1's `proof_message(pc, phone, purpose, nonce)`, with `phone` the
/// SHA-256 of `phone_cert_der` (this phone's own certificate) and `pc` the pinned PC fingerprint.
///
/// # Errors
/// [`AdminProofError::BadPcKey`] or [`AdminProofError::BadNonce`] for a wrong length.
#[uniffi::export]
pub fn admin_proof_message(
    pc_fp: Vec<u8>,
    phone_cert_der: Vec<u8>,
    purpose: AdminPurpose,
    nonce: Vec<u8>,
) -> Result<Vec<u8>, AdminProofError> {
    let pc: [u8; 32] = pc_fp
        .as_slice()
        .try_into()
        .map_err(|_| AdminProofError::BadPcKey)?;
    let nonce: [u8; 32] = nonce
        .as_slice()
        .try_into()
        .map_err(|_| AdminProofError::BadNonce)?;
    let phone = DeviceKey(fingerprint(&phone_cert_der));
    Ok(proof_message(&DeviceKey(pc), &phone, purpose.into(), &Nonce(nonce)).to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcphonic_access::{Access, AccessError, DisplayName, NonceSource, PROOF_MESSAGE_LEN, Role};
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    const PC: [u8; 32] = [0xC0; 32];
    const CERT: &[u8] = b"this phone's certificate (DER in the app)";
    const T0: u64 = 1_000_000_000;
    /// The P-256 SubjectPublicKeyInfo prefix of Android `PublicKey.getEncoded()`.
    const SPKI_PREFIX: [u8; 26] = [
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08,
        0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ];

    struct Fixed([u8; 32]);
    impl NonceSource for Fixed {
        fn fill(&mut self, out: &mut [u8; 32]) -> Result<(), AccessError> {
            *out = self.0;
            Ok(())
        }
    }

    fn home(phone_cert: &[u8], spki: &[u8]) -> (Access, DeviceKey) {
        let phone = DeviceKey(fingerprint(phone_cert));
        let mut a = Access::new(DeviceKey(PC));
        a.pair_device(phone, Role::Phone, DisplayName::new("móvil"))
            .expect("pair");
        a.pc_set_administrator(phone, spki).expect("admin");
        (a, phone)
    }

    #[test]
    fn message_matches_access_layout() {
        let nonce = [0x5A; 32];
        for p in [
            AdminPurpose::StartSession,
            AdminPurpose::Reauth,
            AdminPurpose::AdminAction,
        ] {
            let m = admin_proof_message(PC.to_vec(), CERT.to_vec(), p, nonce.to_vec())
                .expect("message");
            let want = proof_message(
                &DeviceKey(PC),
                &DeviceKey(fingerprint(CERT)),
                p.into(),
                &Nonce(nonce),
            );
            assert_eq!(m.len(), PROOF_MESSAGE_LEN);
            assert_eq!(m, want.to_vec());
        }
        let start = admin_proof_message(
            PC.to_vec(),
            CERT.to_vec(),
            AdminPurpose::StartSession,
            nonce.to_vec(),
        )
        .expect("message");
        assert_eq!(start[88], 1);
    }

    #[test]
    fn wrong_lengths_refused() {
        let p = AdminPurpose::StartSession;
        for bad in [vec![0; 31], vec![0; 33], vec![]] {
            assert_eq!(
                admin_proof_message(bad, CERT.to_vec(), p, vec![0; 32]),
                Err(AdminProofError::BadPcKey)
            );
        }
        assert_eq!(
            admin_proof_message(PC.to_vec(), CERT.to_vec(), p, vec![0; 31]),
            Err(AdminProofError::BadNonce)
        );
    }

    #[test]
    fn unknown_purpose_refused() {
        assert_eq!(purpose_from_wire(WirePurpose::Other(9)), None);
        assert_eq!(purpose_from_wire(WirePurpose::Other(0)), None);
        assert_eq!(
            purpose_from_wire(WirePurpose::StartSession),
            Some(AdminPurpose::StartSession)
        );
        assert_eq!(
            purpose_from_wire(WirePurpose::Reauth),
            Some(AdminPurpose::Reauth)
        );
        assert_eq!(
            purpose_from_wire(WirePurpose::AdminAction),
            Some(AdminPurpose::AdminAction)
        );
    }

    fn vector(field: &str) -> Vec<u8> {
        let text = include_str!("../testdata/admin_proof_vector.txt");
        let value = text
            .lines()
            .find_map(|l| l.strip_prefix(field)?.strip_prefix(' '))
            .expect("field");
        (0..value.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&value[i..i + 2], 16).expect("hex"))
            .collect()
    }

    /// A proof made by Java's `SHA256withECDSA` (the JCA API Android Keystore implements), with
    /// the message built by `testdata/AdminProofVector.java` on its own (purpose 3, admin action),
    /// verifies with `pcphonic-access` end to end.
    #[test]
    fn jca_vector_verifies() {
        let cert = vector("cert");
        let m = admin_proof_message(
            vector("pc"),
            cert.clone(),
            AdminPurpose::AdminAction,
            vector("nonce"),
        )
        .expect("message");
        assert_eq!(m, vector("message"));

        let nonce: [u8; 32] = vector("nonce").try_into().expect("32");
        let (mut a, phone) = home(&cert, &vector("spki"));
        let c = a
            .begin_admin_action(phone, T0, &mut Fixed(nonce))
            .expect("challenge");
        let proof = a
            .finish_admin_action(phone, c.id, &vector("signature"), T0 + 1)
            .expect("JCA signature verifies");
        assert_eq!(proof.device(), phone);
    }

    /// A key and signature in the form Android Keystore gives them (`getEncoded()` SPKI,
    /// `SHA256withECDSA` DER) verify with `pcphonic-access` over the message built here.
    #[test]
    fn android_style_signature_verifies() {
        let rng = SystemRandom::new();
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).expect("key");
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
            .expect("parse");
        let mut spki = SPKI_PREFIX.to_vec();
        spki.extend_from_slice(pair.public_key().as_ref());
        assert_eq!(spki.len(), 91);

        let (mut a, phone) = home(CERT, &spki);
        let c = a
            .begin_admin_action(phone, T0, &mut Fixed([7; 32]))
            .expect("challenge");
        let m = admin_proof_message(
            PC.to_vec(),
            CERT.to_vec(),
            AdminPurpose::AdminAction,
            c.nonce.0.to_vec(),
        )
        .expect("message");
        let sig = pair.sign(&rng, &m).expect("sign");
        let proof = a
            .finish_admin_action(phone, c.id, sig.as_ref(), T0 + 1)
            .expect("verifies");
        assert_eq!(proof.device(), phone);

        // Signed over another phone's certificate: the PC refuses it.
        let c = a
            .begin_admin_action(phone, T0, &mut Fixed([8; 32]))
            .expect("challenge");
        let other = admin_proof_message(
            PC.to_vec(),
            b"another phone".to_vec(),
            AdminPurpose::AdminAction,
            c.nonce.0.to_vec(),
        )
        .expect("message");
        let sig = pair.sign(&rng, &other).expect("sign");
        assert_eq!(
            a.finish_admin_action(phone, c.id, sig.as_ref(), T0 + 1)
                .expect_err("wrong phone"),
            AccessError::BadSignature
        );
    }
}
