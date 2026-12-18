//! Pairing (spec §3, §7.4): the phone's identity, reading a scanned QR and the one-shot
//! pairing exchange, all outside the running engine.
//!
//! `pair_once` blocks the caller (Kotlin runs it on `Dispatchers.IO`) on its own current-thread
//! runtime for at most 10 s. While the QR's addresses are tried, one broadcast probe round runs
//! on the phone's wifi/tether interfaces: a reply means the PC is there (for the diagnostic)
//! and gives one more address to try if the QR's ones failed. Nothing here logs the link,
//! token, fingerprint, addresses or names.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pcphonic_proto::{Majors, PairingError, PairingInfo, SUPPORTED_MAJORS};
use pcphonic_transport::{ClientOptions, Congestion, Identity, PairOutcome, PhoneEndpoint, Prober};

use crate::api::{LinkError, PairResult, PairingLink, TrustedPc};
use crate::clock;
use crate::net::{Iface, diagnose, random_u64};

/// Overall cap on [`pair_once`].
pub const PAIR_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest display name sent to the PC (`Hello` limit), in bytes.
pub const MAX_DEVICE_NAME: usize = pcphonic_proto::control::MAX_NAME;

/// Reads a scanned link. Anything that is not a phase-2 PCphonic code (another link, the
/// never-shipped format 1, a damaged code) is `NotOurs`; a newer format is `UpdatePhone`.
pub fn parse_link(uri: &str) -> Result<(PairingInfo, PairingLink), LinkError> {
    match PairingInfo::parse(uri) {
        Ok(info) => {
            let link = PairingLink {
                pc_id: info.pc_id().to_text(),
                raw: uri.to_owned(),
            };
            Ok((info, link))
        }
        Err(PairingError::UnsupportedVersion(v)) if v > pcphonic_proto::PAIRING_FORMAT => {
            Err(LinkError::UpdatePhone)
        }
        Err(_) => Err(LinkError::NotOurs),
    }
}

/// Pairs with the PC of `info`: the QR's addresses first, then any address that answered the
/// probe. `ifaces` feed the probe targets and the diagnostic on failure.
pub fn pair_blocking(
    identity: Identity,
    info: &PairingInfo,
    device_name: &str,
    ifaces: &[Iface],
    timeout: Duration,
) -> PairResult {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return PairResult::Unreachable { diagnostic: None };
    };
    rt.block_on(pair(identity, info, device_name, ifaces, timeout))
}

async fn pair(
    identity: Identity,
    info: &PairingInfo,
    device_name: &str,
    ifaces: &[Iface],
    timeout: Duration,
) -> PairResult {
    let deadline = Instant::now() + timeout;
    let Some(majors) = Majors::new(SUPPORTED_MAJORS) else {
        return PairResult::UpdateNeeded;
    };
    let opts = ClientOptions {
        identity,
        device_name: crate::api::truncate_name(device_name, MAX_DEVICE_NAME).to_owned(),
        app_version: env!("CARGO_PKG_VERSION").into(),
        congestion: Congestion::Floor,
        clock: Arc::new(clock::now_us),
        majors,
    };
    let Ok(ep) = PhoneEndpoint::bind(opts) else {
        return PairResult::Unreachable { diagnostic: None };
    };
    let probe = probe_once(info, ifaces);
    let attempt = tokio::time::timeout_at(deadline.into(), ep.pair(info));
    let (outcome, probed) = tokio::join!(attempt, probe);
    let mut outcome = outcome.unwrap_or(PairOutcome::Unreachable);
    if outcome == PairOutcome::Unreachable
        && let Some(addr) = probed
        && !info.addrs.contains(&addr.ip())
    {
        let retry = ep.pair_addr(info, addr);
        outcome = tokio::time::timeout_at(deadline.into(), retry)
            .await
            .unwrap_or(PairOutcome::Unreachable);
    }
    match outcome {
        PairOutcome::Paired {
            pc_name,
            port,
            addrs,
        } => PairResult::Paired {
            pc: TrustedPc {
                fp: info.cert_fingerprint.to_vec(),
                pc_id: info.pc_id().to_text(),
                name: pc_name,
                port,
                // The PC's `Addresses` are the freshest; the QR's if it sent none.
                addrs: if addrs.is_empty() {
                    &info.addrs
                } else {
                    &addrs
                }
                .iter()
                .map(IpAddr::to_string)
                .collect(),
                majors: info
                    .majors
                    .map(|m| m.as_slice().to_vec())
                    .unwrap_or_default(),
            },
        },
        PairOutcome::Expired => PairResult::Expired,
        PairOutcome::Used => PairResult::Used,
        PairOutcome::UpdatePc => PairResult::UpdatePc,
        PairOutcome::UpdatePhone => PairResult::UpdatePhone,
        PairOutcome::UpdateNeeded => PairResult::UpdateNeeded,
        PairOutcome::Unreachable => PairResult::Unreachable {
            diagnostic: diagnose(ifaces, &info.addrs, Some(probed.is_some()), None),
        },
    }
}

/// One probe round for the QR's PC on the phone's wifi/tether interfaces: where it answered.
async fn probe_once(info: &PairingInfo, ifaces: &[Iface]) -> Option<SocketAddr> {
    let targets = crate::net::probe_targets(ifaces, false);
    if targets.is_empty() {
        return None;
    }
    let prober = Prober::bind().ok()?;
    let nonce = random_u64();
    prober.send(&targets, info.pc_id(), nonce).await;
    prober
        .recv_reply(nonce, Duration::from_secs(2))
        .await
        .map(|(addr, _)| addr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcphonic_proto::PAIRING_BASE;

    fn info() -> PairingInfo {
        PairingInfo {
            cert_fingerprint: [3; 32],
            token: [4; 16],
            port: 47801,
            addrs: vec!["192.168.1.20".parse().unwrap()],
            majors: Majors::new(&[2]),
        }
    }

    #[test]
    fn parse_link_maps_errors() {
        let uri = info().to_uri().unwrap();
        let (parsed, link) = parse_link(&uri).unwrap();
        assert_eq!(parsed, info());
        assert_eq!(link.raw, uri);
        assert_eq!(link.pc_id, info().pc_id().to_text());
        // Format byte rewritten: 1 (never shipped) is not ours, 3 (newer) needs this app updated.
        let payload = |format: u8| {
            use base64::Engine as _;
            let mut p = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(uri.strip_prefix(PAIRING_BASE).unwrap())
                .unwrap();
            p[0] = format;
            format!(
                "{PAIRING_BASE}{}",
                base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(p)
            )
        };
        assert_eq!(parse_link(&payload(1)).unwrap_err(), LinkError::NotOurs);
        assert_eq!(parse_link(&payload(3)).unwrap_err(), LinkError::UpdatePhone);
        assert_eq!(
            parse_link("https://example.com/p#abc").unwrap_err(),
            LinkError::NotOurs
        );
        assert_eq!(
            parse_link(&format!("{PAIRING_BASE}!!!")).unwrap_err(),
            LinkError::NotOurs
        );
    }
}
