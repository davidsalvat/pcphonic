//! Shared test helpers: phones with a real P-256 administrator key, and small builders.
#![allow(dead_code)]

use pcphonic_access::{AppIdentity, DeviceKey, DisplayName};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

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
