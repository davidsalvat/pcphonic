//! A device's identity: a self-signed certificate and its private key.
//!
//! Identity is the key (spec §2.c): certificates are ECDSA P-256 / SHA-256, self-signed, with
//! the single SAN `pcphonic`; peers pin them by the SHA-256 of the whole DER. Names and validity
//! dates are never checked.

use std::fmt;

use rustls::SignatureScheme;
use rustls::crypto::ring::sign::any_ecdsa_type;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::TransportError;

/// The only subject alternative name our certificates carry (ignored by our verifiers).
const SAN: &str = "pcphonic";

/// SHA-256 of a certificate's DER encoding: how peers pin each other.
pub fn fingerprint(cert_der: &[u8]) -> [u8; 32] {
    Sha256::digest(cert_der).into()
}

/// A device's private key (PKCS#8 DER, zeroized on drop) and self-signed certificate (DER).
///
/// `Debug` prints nothing about either: keys and fingerprints never reach logs.
#[derive(Clone)]
pub struct Identity {
    key_pkcs8: Zeroizing<Vec<u8>>,
    cert_der: Vec<u8>,
}

impl Identity {
    /// Generates a fresh ECDSA P-256 key and a self-signed certificate for it.
    ///
    /// Not `rcgen::generate_simple_self_signed`: its default key in rcgen 0.14 is P-384, and
    /// the spec fixes P-256 / SHA-256.
    pub fn generate() -> Result<Self, TransportError> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
            .map_err(|_| TransportError::Identity)?;
        let cert = rcgen::CertificateParams::new(vec![SAN.to_owned()])
            .and_then(|params| params.self_signed(&key))
            .map_err(|_| TransportError::Identity)?;
        Ok(Self {
            key_pkcs8: Zeroizing::new(key.serialize_der()),
            cert_der: cert.der().to_vec(),
        })
    }

    /// Rebuilds an identity loaded from storage. Fails with [`TransportError::Identity`] when
    /// either part is malformed, the key is not ECDSA P-256, or the key does not belong to the
    /// certificate.
    pub fn from_parts(key_pkcs8: Vec<u8>, cert_der: Vec<u8>) -> Result<Self, TransportError> {
        let key_pkcs8 = Zeroizing::new(key_pkcs8);
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pkcs8.as_slice()));
        let signing = any_ecdsa_type(&key).map_err(|_| TransportError::Identity)?;
        if signing
            .choose_scheme(&[SignatureScheme::ECDSA_NISTP256_SHA256])
            .is_none()
        {
            return Err(TransportError::Identity);
        }
        let cert = CertificateDer::from(cert_der.as_slice()).into_owned();
        CertifiedKey::new(vec![cert], signing)
            .keys_match()
            .map_err(|_| TransportError::Identity)?;
        Ok(Self {
            key_pkcs8,
            cert_der,
        })
    }

    /// SHA-256 of this identity's certificate DER.
    pub fn fingerprint(&self) -> [u8; 32] {
        fingerprint(&self.cert_der)
    }

    /// The private key, PKCS#8 DER. Secret: never log or display it.
    pub fn key_pkcs8(&self) -> &[u8] {
        &self.key_pkcs8
    }

    /// The certificate, DER.
    pub fn cert_der(&self) -> &[u8] {
        &self.cert_der
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn fingerprint_is_sha256_of_der() {
        let want = unhex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(fingerprint(b"abc").to_vec(), want);
    }

    #[test]
    fn generated_identity_round_trips_through_parts() {
        let id = Identity::generate().unwrap();
        assert_eq!(id.fingerprint(), fingerprint(id.cert_der()));
        let back = Identity::from_parts(id.key_pkcs8().to_vec(), id.cert_der().to_vec()).unwrap();
        assert_eq!(back.key_pkcs8(), id.key_pkcs8());
        assert_eq!(back.cert_der(), id.cert_der());
        assert_eq!(back.fingerprint(), id.fingerprint());
    }

    #[test]
    fn generated_identity_is_ecdsa_p256() {
        let id = Identity::generate().unwrap();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_pkcs8()));
        let signing = any_ecdsa_type(&key).unwrap();
        assert!(
            signing
                .choose_scheme(&[SignatureScheme::ECDSA_NISTP256_SHA256])
                .is_some()
        );
    }

    #[test]
    fn non_p256_identity_rejected() {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
        let cert = rcgen::CertificateParams::new(vec![SAN.to_owned()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let r = Identity::from_parts(key.serialize_der(), cert.der().to_vec());
        assert!(matches!(r, Err(TransportError::Identity)));
    }

    #[test]
    fn two_identities_differ() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert_ne!(a.key_pkcs8(), b.key_pkcs8());
    }

    #[test]
    fn mismatched_key_and_cert_rejected() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let r = Identity::from_parts(a.key_pkcs8().to_vec(), b.cert_der().to_vec());
        assert!(matches!(r, Err(TransportError::Identity)));
    }

    #[test]
    fn garbage_parts_rejected() {
        let a = Identity::generate().unwrap();
        let bad_key = Identity::from_parts(vec![1, 2, 3], a.cert_der().to_vec());
        assert!(matches!(bad_key, Err(TransportError::Identity)));
        let bad_cert = Identity::from_parts(a.key_pkcs8().to_vec(), vec![0x30, 0x03, 1, 2, 3]);
        assert!(matches!(bad_cert, Err(TransportError::Identity)));
    }

    #[test]
    fn identity_debug_shows_no_key_bytes() {
        let id = Identity::generate().unwrap();
        let dbg = format!("{id:?}");
        assert!(dbg.starts_with("Identity"));
        // No digits at all: neither key bytes nor the fingerprint, in any radix.
        assert!(!dbg.chars().any(|c| c.is_ascii_digit()), "{dbg}");
    }
}
