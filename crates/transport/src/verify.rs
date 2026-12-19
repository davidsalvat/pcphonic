//! rustls certificate verifiers that pin peers by certificate fingerprint.
//!
//! Spec §4.1: there is no CA. A certificate is accepted only if the SHA-256 of its DER matches a
//! pinned fingerprint (constant-time compare); any certificate chain is refused; names and
//! validity dates are ignored. Handshake signatures are verified normally (TLS 1.3 only) with
//! the ring provider's algorithms, so possession of the pinned key is still proven.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{CertificateError, DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};
use subtle::ConstantTimeEq;

use crate::identity::fingerprint;
use crate::trust::TrustState;

/// The ring provider's signature verification algorithms.
///
/// rustls 0.23.48 deprecated the ring provider because it lacks post-quantum key exchange.
/// We still use ring (spec §4.1, plan Global Constraints): aws-lc-rs needs a C/NASM toolchain
/// for the Windows and Android builds. Only signature verification is taken from it here.
#[allow(deprecated)]
fn algorithms() -> WebPkiSupportedAlgorithms {
    rustls::crypto::ring::default_provider().signature_verification_algorithms
}

/// Peers are expected to send exactly one self-signed certificate.
fn reject_chain(intermediates: &[CertificateDer<'_>]) -> Result<(), Error> {
    if intermediates.is_empty() {
        Ok(())
    } else {
        Err(Error::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure,
        ))
    }
}

/// An unknown key: not the pinned PC, or not a trusted phone (and no window open).
fn not_pinned() -> Error {
    Error::InvalidCertificate(CertificateError::UnknownIssuer)
}

fn tls12_refused() -> Error {
    Error::PeerIncompatible(rustls::PeerIncompatible::Tls12NotOffered)
}

/// Phone side: accepts only the PC certificate whose fingerprint came from the QR code.
pub struct PinnedServer {
    fp: [u8; 32],
    verified: Arc<AtomicBool>,
    algs: WebPkiSupportedAlgorithms,
}

impl PinnedServer {
    /// A verifier pinned to `fp`, and a flag set once the peer has proven it holds the pinned
    /// key: the certificate matched *and* its TLS 1.3 handshake signature verified. A TLS alert
    /// received after that comes from the genuine PC (spec §3.5); a local verification error
    /// with the flag unset means an impostor or a different PC, never "this PC forgot me".
    pub fn new(fp: [u8; 32]) -> (Arc<Self>, Arc<AtomicBool>) {
        let verified = Arc::new(AtomicBool::new(false));
        let v = Arc::new(Self {
            fp,
            verified: Arc::clone(&verified),
            algs: algorithms(),
        });
        (v, verified)
    }
}

impl fmt::Debug for PinnedServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedServer").finish_non_exhaustive()
    }
}

impl ServerCertVerifier for PinnedServer {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        reject_chain(intermediates)?;
        if bool::from(fingerprint(end_entity).ct_eq(&self.fp)) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(not_pinned())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(tls12_refused())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        let valid = verify_tls13_signature(message, cert, dss, &self.algs)?;
        // rustls passes the end-entity certificate it already accepted; re-checking the
        // fingerprint keeps the flag honest whatever the call order.
        if bool::from(fingerprint(cert).ct_eq(&self.fp)) {
            self.verified.store(true, Ordering::SeqCst);
        }
        Ok(valid)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// PC side: accepts trusted phones, and any phone while a pairing window is open (the token
/// check on the control stream then decides; spec §3.3).
pub struct PinnedClients {
    trust: Arc<TrustState>,
    algs: WebPkiSupportedAlgorithms,
}

impl PinnedClients {
    /// A verifier reading the live `trust` state on every handshake.
    pub fn new(trust: Arc<TrustState>) -> Arc<Self> {
        Arc::new(Self {
            trust,
            algs: algorithms(),
        })
    }
}

impl fmt::Debug for PinnedClients {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedClients").finish_non_exhaustive()
    }
}

impl ClientCertVerifier for PinnedClients {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        reject_chain(intermediates)?;
        let trusted = self.trust.is_trusted(&fingerprint(end_entity));
        let window = self.trust.window_open();
        if trusted || window {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(not_pinned())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(tls12_refused())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Identity, PairingWindow, TrustList, TrustState, TrustedPhone, WindowTiming};
    use rustls::internal::msgs::codec::{Codec, Reader};
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, SignatureScheme};
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    fn der(id: &Identity) -> CertificateDer<'_> {
        CertificateDer::from(id.cert_der())
    }

    fn name() -> ServerName<'static> {
        ServerName::try_from("pcphonic").unwrap()
    }

    /// Signs `msg` with the identity's key as a TLS 1.3 handshake would.
    fn sign(id: &Identity, msg: &[u8]) -> DigitallySignedStruct {
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_pkcs8()));
        let signing = rustls::crypto::ring::sign::any_ecdsa_type(&key).unwrap();
        let signer = signing
            .choose_scheme(&[SignatureScheme::ECDSA_NISTP256_SHA256])
            .unwrap();
        let sig = signer.sign(msg).unwrap();
        let mut enc = Vec::new();
        SignatureScheme::ECDSA_NISTP256_SHA256.encode(&mut enc);
        enc.extend_from_slice(&u16::try_from(sig.len()).unwrap().to_be_bytes());
        enc.extend_from_slice(&sig);
        DigitallySignedStruct::read(&mut Reader::init(&enc)).unwrap()
    }

    fn phone(fp: [u8; 32]) -> TrustedPhone {
        TrustedPhone {
            fp,
            name: "phone".into(),
            paired_at: 1,
            last_seen: 1,
        }
    }

    #[test]
    fn server_accepts_pinned() {
        let pc = Identity::generate().unwrap();
        let (v, flag) = PinnedServer::new(pc.fingerprint());
        assert!(!flag.load(Ordering::SeqCst));
        v.verify_server_cert(&der(&pc), &[], &name(), &[], UnixTime::now())
            .unwrap();
        // The certificate alone proves nothing (it is public): only the handshake signature
        // proves the peer holds the pinned key.
        assert!(!flag.load(Ordering::SeqCst));
        let dss = sign(&pc, b"transcript");
        v.verify_tls13_signature(b"transcript", &der(&pc), &dss)
            .unwrap();
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn flag_not_set_by_a_bad_signature_or_another_key() {
        let pc = Identity::generate().unwrap();
        let other = Identity::generate().unwrap();
        let (v, flag) = PinnedServer::new(pc.fingerprint());
        let dss = sign(&pc, b"transcript");
        assert!(
            v.verify_tls13_signature(b"tampered", &der(&pc), &dss)
                .is_err()
        );
        // A valid signature by some other (unpinned) key.
        let dss_other = sign(&other, b"transcript");
        assert!(
            v.verify_tls13_signature(b"transcript", &der(&other), &dss_other)
                .is_ok()
        );
        assert!(!flag.load(Ordering::SeqCst));
    }

    #[test]
    fn server_ignores_name() {
        let pc = Identity::generate().unwrap();
        let (v, _) = PinnedServer::new(pc.fingerprint());
        let other = ServerName::try_from("example.com").unwrap();
        v.verify_server_cert(&der(&pc), &[], &other, &[], UnixTime::now())
            .unwrap();
    }

    #[test]
    fn server_rejects_other_cert() {
        let pc = Identity::generate().unwrap();
        let impostor = Identity::generate().unwrap();
        let (v, flag) = PinnedServer::new(pc.fingerprint());
        let r = v.verify_server_cert(&der(&impostor), &[], &name(), &[], UnixTime::now());
        assert!(r.is_err());
        assert!(!flag.load(Ordering::SeqCst));
    }

    #[test]
    fn server_rejects_intermediates() {
        let pc = Identity::generate().unwrap();
        let (v, flag) = PinnedServer::new(pc.fingerprint());
        let r = v.verify_server_cert(&der(&pc), &[der(&pc)], &name(), &[], UnixTime::now());
        assert!(r.is_err());
        assert!(!flag.load(Ordering::SeqCst));
    }

    #[test]
    fn server_tls12_signature_is_error() {
        let pc = Identity::generate().unwrap();
        let (v, _) = PinnedServer::new(pc.fingerprint());
        let dss = sign(&pc, b"hello");
        assert!(v.verify_tls12_signature(b"hello", &der(&pc), &dss).is_err());
    }

    #[test]
    fn tls13_signatures_are_checked_against_the_cert() {
        let pc = Identity::generate().unwrap();
        let other = Identity::generate().unwrap();
        let (v, _) = PinnedServer::new(pc.fingerprint());
        let dss = sign(&pc, b"transcript");
        assert!(
            v.verify_tls13_signature(b"transcript", &der(&pc), &dss)
                .is_ok()
        );
        assert!(
            v.verify_tls13_signature(b"tampered", &der(&pc), &dss)
                .is_err()
        );
        assert!(
            v.verify_tls13_signature(b"transcript", &der(&other), &dss)
                .is_err()
        );
        assert!(
            v.supported_verify_schemes()
                .contains(&SignatureScheme::ECDSA_NISTP256_SHA256)
        );

        let c = PinnedClients::new(Arc::new(TrustState::new(TrustList::default())));
        assert!(
            c.verify_tls13_signature(b"transcript", &der(&pc), &dss)
                .is_ok()
        );
        assert!(
            c.verify_tls13_signature(b"tampered", &der(&pc), &dss)
                .is_err()
        );
        assert!(
            c.verify_tls12_signature(b"transcript", &der(&pc), &dss)
                .is_err()
        );
    }

    #[test]
    fn client_accepts_trusted() {
        let phone_id = Identity::generate().unwrap();
        let mut list = TrustList::default();
        list.add(phone(phone_id.fingerprint()));
        let v = PinnedClients::new(Arc::new(TrustState::new(list)));
        v.verify_client_cert(&der(&phone_id), &[], UnixTime::now())
            .unwrap();
    }

    #[test]
    fn client_rejects_unknown_without_window() {
        let known = Identity::generate().unwrap();
        let stranger = Identity::generate().unwrap();
        let mut list = TrustList::default();
        list.add(phone(known.fingerprint()));
        let v = PinnedClients::new(Arc::new(TrustState::new(list)));
        assert!(
            v.verify_client_cert(&der(&stranger), &[], UnixTime::now())
                .is_err()
        );
    }

    #[test]
    fn client_rejects_intermediates_even_if_trusted() {
        let phone_id = Identity::generate().unwrap();
        let mut list = TrustList::default();
        list.add(phone(phone_id.fingerprint()));
        let v = PinnedClients::new(Arc::new(TrustState::new(list)));
        let r = v.verify_client_cert(&der(&phone_id), &[der(&phone_id)], UnixTime::now());
        assert!(r.is_err());
    }

    #[test]
    fn client_accepts_unknown_only_while_window_open() {
        let stranger = Identity::generate().unwrap();
        let trust = Arc::new(TrustState::new(TrustList::default()));
        let v = PinnedClients::new(Arc::clone(&trust));
        let check = || {
            v.verify_client_cert(&der(&stranger), &[], UnixTime::now())
                .is_ok()
        };
        assert!(!check());

        let now = Instant::now();
        trust.with_window(|w| *w = Some(PairingWindow::open(now, WindowTiming::DEFAULT)));
        assert!(check());

        // A window consumed by a successful pairing no longer admits strangers.
        trust.with_window(|w| {
            let w = w.as_mut().unwrap();
            let token = w.token();
            assert_eq!(w.check(&token, now), crate::TokenCheck::Ok);
        });
        assert!(!check());

        trust.with_window(|w| *w = None);
        assert!(!check());
    }

    #[test]
    fn client_auth_is_mandatory() {
        let v = PinnedClients::new(Arc::new(TrustState::new(TrustList::default())));
        assert!(v.offer_client_auth());
        assert!(v.client_auth_mandatory());
        assert!(v.root_hint_subjects().is_empty());
    }

    #[test]
    fn debug_shows_no_fingerprint() {
        let pc = Identity::generate().unwrap();
        let (v, _) = PinnedServer::new(pc.fingerprint());
        let dbg = format!("{v:?}");
        assert!(!dbg.chars().any(|c| c.is_ascii_digit()), "{dbg}");
    }
}
