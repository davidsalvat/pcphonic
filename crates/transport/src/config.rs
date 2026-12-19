//! QUIC and TLS configuration for both roles (spec §4.1).
//!
//! PC = server, phone = client. TLS 1.3 only with the ring provider, ALPN `pcphonic/<major>`,
//! mutual authentication by pinned certificate fingerprints ([`crate::verify`]), no 0-RTT and
//! **no session resumption**: a resumed TLS 1.3 session skips the certificate verifiers, so a
//! phone removed from the trust list could get back in, and the phone's "server verified" flag
//! would not be set. Every connection is a full handshake.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use quinn::congestion::CubicConfig;
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{IdleTimeout, TransportConfig, VarInt};
use rustls::client::Resumption;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::NoServerSessionStorage;
use rustls::sign::{CertifiedKey, SingleCertAndKey};

use pcphonic_proto::{SUPPORTED_MAJORS, alpn};

use crate::TransportError;
use crate::congestion::FloorFactory;
use crate::identity::Identity;
use crate::trust::TrustState;
use crate::verify::{PinnedClients, PinnedServer};

/// The server name the phone sends (SNI). Our verifiers ignore it.
pub const SERVER_NAME: &str = "pcphonic";

/// QUIC keepalive (spec §4.7): keeps the path warm while the microphone is paused.
pub const KEEP_ALIVE: Duration = Duration::from_secs(1);
/// Idle timeout: a peer silent this long is gone.
pub const IDLE_TIMEOUT_MS: u32 = 5_000;
/// Received datagrams buffered before quinn drops the oldest: one 150 ms wifi clump of video at
/// the highest pace (~1.4 MB) lands at once, and the Speaker or Mic frames inside it must survive
/// until the reader catches up. It only fills while a reader lags, so it adds no delay. The
/// `max_datagram_frame_size` quinn advertises is capped at 65 535 either way: no protocol change.
pub const DATAGRAM_RECEIVE_BUFFER: usize = 2 * 1024 * 1024;
/// Datagrams queued for sending: ~4 Mic frames. When full quinn drops the *oldest*, so a stall
/// costs old audio, never added delay (spec §2.a, mitigation 2).
pub const DATAGRAM_SEND_BUFFER: usize = 4_400;
/// Initial path MTU (QUIC's minimum); MTU discovery stays on.
pub const INITIAL_MTU: u16 = 1_200;
/// `Connection::max_datagram_size()` at [`INITIAL_MTU`] with quinn's 8-byte connection IDs: the
/// datagram limit of every path, since MTU discovery never goes below the initial MTU. A full video
/// fragment (`VIDEO_FRAGMENT_HEADER_LEN` + `pcphonic_video::MAX_FRAGMENT_PAYLOAD`) is exactly this
/// long (pinned by `tests/video_datagram.rs`).
pub const BASE_MAX_DATAGRAM: usize = 1_162;

/// Which congestion controller the *sending* side uses (spec §2.a, decision gate).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Congestion {
    /// Cubic with the [`crate::congestion::FLOOR_WINDOW`] floor (production).
    Floor,
    /// quinn's default Cubic (comparison runs only).
    Default,
}

/// The ring crypto provider restricted to what we use.
///
/// rustls 0.23.48 deprecated the ring provider because it lacks post-quantum key exchange.
/// The spec keeps ring (§2.a): aws-lc-rs needs CMake/NASM for the Windows and Android builds.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// This device's certificate and signing key, for either role. The key bytes are borrowed,
/// not copied: only ring's parsed key lives on.
fn certified_key(id: &Identity) -> Result<Arc<SingleCertAndKey>, TransportError> {
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_pkcs8()));
    let signing =
        rustls::crypto::ring::sign::any_ecdsa_type(&key).map_err(|_| TransportError::Identity)?;
    let cert = CertificateDer::from(id.cert_der().to_vec());
    Ok(Arc::new(SingleCertAndKey::from(CertifiedKey::new(
        vec![cert],
        signing,
    ))))
}

fn alpns(majors: &[u8]) -> Vec<Vec<u8>> {
    majors.iter().map(|&m| alpn(m)).collect()
}

/// The QUIC transport settings of spec §4.1.
pub fn transport_config(cc: Congestion) -> TransportConfig {
    let mut t = TransportConfig::default();
    t.keep_alive_interval(Some(KEEP_ALIVE))
        .max_idle_timeout(Some(IdleTimeout::from(VarInt::from_u32(IDLE_TIMEOUT_MS))))
        .datagram_receive_buffer_size(Some(DATAGRAM_RECEIVE_BUFFER))
        .datagram_send_buffer_size(DATAGRAM_SEND_BUFFER)
        .initial_mtu(INITIAL_MTU);
    match cc {
        Congestion::Floor => t.congestion_controller_factory(Arc::new(FloorFactory::default())),
        Congestion::Default => t.congestion_controller_factory(Arc::new(CubicConfig::default())),
    };
    t
}

/// [`transport_config`] for a session (spec §4.2): the phone may open exactly one bidirectional
/// stream (the control stream) and nobody opens unidirectional streams. `accept_control` is
/// `true` on the PC (it accepts that stream) and `false` on the phone (the PC opens none).
pub fn session_transport_config(cc: Congestion, accept_control: bool) -> TransportConfig {
    let mut t = transport_config(cc);
    t.max_concurrent_bidi_streams(VarInt::from_u32(u32::from(accept_control)))
        .max_concurrent_uni_streams(VarInt::from_u32(0));
    t
}

/// The PC's server configuration: accepts trusted phones, and unknown ones only while a
/// pairing window is open in `trust`. ALPN: one entry per [`SUPPORTED_MAJORS`].
pub fn server_config(
    id: &Identity,
    trust: Arc<TrustState>,
    cc: Congestion,
) -> Result<quinn::ServerConfig, TransportError> {
    server_config_for(id, trust, cc, SUPPORTED_MAJORS)
}

/// [`server_config`] offering the given protocol `majors` (tests simulate other versions).
pub fn server_config_for(
    id: &Identity,
    trust: Arc<TrustState>,
    cc: Congestion,
    majors: &[u8],
) -> Result<quinn::ServerConfig, TransportError> {
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(PinnedClients::new(trust))
        .with_cert_resolver(certified_key(id)?);
    tls.alpn_protocols = alpns(majors);
    // No 0-RTT (replay) and no resumption (it would skip the client verifier).
    tls.max_early_data_size = 0;
    tls.send_tls13_tickets = 0;
    tls.session_storage = Arc::new(NoServerSessionStorage {});
    let crypto = QuicServerConfig::try_from(tls).map_err(|_| TransportError::QuicConfig)?;
    let mut server = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    server.transport_config(Arc::new(transport_config(cc)));
    Ok(server)
}

/// The phone's client configuration, pinned to the PC fingerprint `pc_fp`. Also returns the
/// flag set once the PC has proven it holds the pinned key (see [`PinnedServer::new`]).
pub fn client_config(
    id: &Identity,
    pc_fp: [u8; 32],
    cc: Congestion,
) -> Result<(quinn::ClientConfig, Arc<AtomicBool>), TransportError> {
    client_config_for(id, pc_fp, cc, SUPPORTED_MAJORS)
}

/// [`client_config`] offering the given protocol `majors`.
pub fn client_config_for(
    id: &Identity,
    pc_fp: [u8; 32],
    cc: Congestion,
    majors: &[u8],
) -> Result<(quinn::ClientConfig, Arc<AtomicBool>), TransportError> {
    let (verifier, verified) = PinnedServer::new(pc_fp);
    let mut tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_cert_resolver(certified_key(id)?);
    tls.alpn_protocols = alpns(majors);
    tls.enable_early_data = false;
    tls.resumption = Resumption::disabled();
    let crypto = QuicClientConfig::try_from(tls).map_err(|_| TransportError::QuicConfig)?;
    let mut client = quinn::ClientConfig::new(Arc::new(crypto));
    client.transport_config(Arc::new(transport_config(cc)));
    Ok((client, verified))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::TrustList;

    #[test]
    fn transport_config_builds_for_both_choices() {
        for cc in [Congestion::Floor, Congestion::Default] {
            let t = transport_config(cc);
            let dbg = format!("{t:?}");
            assert!(dbg.contains("datagram_send_buffer_size: 4400"), "{dbg}");
            assert!(
                dbg.contains("datagram_receive_buffer_size: Some(2097152)"),
                "{dbg}"
            );
            assert!(dbg.contains("keep_alive_interval: Some(1s)"), "{dbg}");
            assert!(dbg.contains("max_idle_timeout: Some(5000)"), "{dbg}");
            assert!(dbg.contains("initial_mtu: 1200"), "{dbg}");
        }
    }

    #[test]
    fn session_stream_limits() {
        let pc = format!("{:?}", session_transport_config(Congestion::Floor, true));
        assert!(pc.contains("max_concurrent_bidi_streams: 1"), "{pc}");
        assert!(pc.contains("max_concurrent_uni_streams: 0"), "{pc}");
        assert!(pc.contains("keep_alive_interval: Some(1s)"), "{pc}");
        let phone = format!("{:?}", session_transport_config(Congestion::Floor, false));
        assert!(phone.contains("max_concurrent_bidi_streams: 0"), "{phone}");
        assert!(phone.contains("max_concurrent_uni_streams: 0"), "{phone}");
    }

    #[test]
    fn configs_build_for_both_roles() {
        let pc = Identity::generate().unwrap();
        let phone = Identity::generate().unwrap();
        let trust = Arc::new(TrustState::new(TrustList::default()));
        for cc in [Congestion::Floor, Congestion::Default] {
            server_config(&pc, Arc::clone(&trust), cc).unwrap();
            let (_, flag) = client_config(&phone, pc.fingerprint(), cc).unwrap();
            assert!(!flag.load(std::sync::atomic::Ordering::SeqCst));
        }
    }

    #[test]
    fn alpn_list_follows_majors() {
        assert_eq!(alpns(SUPPORTED_MAJORS), vec![b"pcphonic/2".to_vec()]);
        assert_eq!(
            alpns(&[2, 3]),
            vec![b"pcphonic/2".to_vec(), b"pcphonic/3".to_vec()]
        );
    }
}
