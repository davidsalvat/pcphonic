//! Shared test helpers: phones with a real P-256 administrator key, and small builders.
#![allow(dead_code)]

use pcphonic_access::{
    Access, AccessError, AppIdentity, Challenge, DeviceKey, DisplayName, NonceSource, Role,
    proof_message,
};
use ring::rand::SystemRandom;
use ring::signature::{
    ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair,
};

/// The fixed DER prefix of a P-256 SubjectPublicKeyInfo, as Android `PublicKey.getEncoded()` gives.
pub const SPKI_PREFIX: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

/// The PC's own key in every test home.
pub const PC: DeviceKey = DeviceKey([0xC0; 32]);

/// A phone with a fresh administrator key pair (what Android Keystore would hold).
pub struct TestPhone {
    pub key: DeviceKey,
    pair: EcdsaKeyPair,
    pkcs8: Vec<u8>,
}

impl TestPhone {
    pub fn new(seed: u8) -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .expect("generate key");
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
            .expect("parse key");
        Self {
            key: DeviceKey([seed; 32]),
            pair,
            pkcs8: pkcs8.as_ref().to_vec(),
        }
    }

    /// The 91-byte SubjectPublicKeyInfo of the administrator key.
    pub fn spki(&self) -> Vec<u8> {
        let mut out = SPKI_PREFIX.to_vec();
        out.extend_from_slice(self.pair.public_key().as_ref());
        out
    }

    /// An ASN.1 DER ECDSA P-256 / SHA-256 signature, like `SHA256withECDSA` on Android.
    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.pair
            .sign(&SystemRandom::new(), msg)
            .expect("sign")
            .as_ref()
            .to_vec()
    }
}

pub fn identity(path: &str, signer: Option<&str>, hash: u8) -> AppIdentity {
    AppIdentity::new(path, signer, [hash; 32])
}

pub fn name(s: &str) -> DisplayName {
    DisplayName::new(s)
}

impl TestPhone {
    /// A 64-byte fixed-size (r ‖ s) signature: not the form the PC accepts.
    pub fn sign_fixed(&self, msg: &[u8]) -> Vec<u8> {
        let rng = SystemRandom::new();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &self.pkcs8, &rng)
            .expect("parse key");
        pair.sign(&rng, msg).expect("sign").as_ref().to_vec()
    }
}

/// Deterministic nonces: `[n; 32]`, then `[n + 1; 32]`, …
pub struct CountingNonces(pub u8);

impl NonceSource for CountingNonces {
    fn fill(&mut self, out: &mut [u8; 32]) -> Result<(), AccessError> {
        *out = [self.0; 32];
        self.0 = self.0.wrapping_add(1);
        Ok(())
    }
}

/// The PC and one administrator phone.
pub fn admin_home() -> (Access, TestPhone) {
    let phone = TestPhone::new(1);
    let mut a = Access::new(PC);
    a.pair_device(phone.key, Role::Phone, name("Pixel de Ana"))
        .expect("pair");
    a.pc_set_administrator(phone.key, &phone.spki())
        .expect("admin");
    (a, phone)
}

/// Adds another administrator phone to `a`.
pub fn add_admin(a: &mut Access, seed: u8) -> TestPhone {
    let phone = TestPhone::new(seed);
    a.pair_device(phone.key, Role::Phone, name("Otro móvil"))
        .expect("pair");
    a.pc_set_administrator(phone.key, &phone.spki())
        .expect("admin");
    phone
}

impl TestPhone {
    /// The phone's answer to a challenge from the test PC: what WS10 does after the biometric
    /// prompt.
    pub fn answer(&self, challenge: &Challenge) -> Vec<u8> {
        self.sign(&proof_message(
            &PC,
            &self.key,
            challenge.purpose,
            &challenge.nonce,
        ))
    }
}

impl TestPhone {
    /// The same phone (same keys), as a separate value.
    pub fn clone_phone(&self) -> Self {
        let rng = SystemRandom::new();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &self.pkcs8, &rng)
            .expect("parse key");
        Self {
            key: self.key,
            pair,
            pkcs8: self.pkcs8.clone(),
        }
    }
}
