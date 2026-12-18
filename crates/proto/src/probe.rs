//! Phase-2 discovery datagrams (§5.2), sent to UDP [`DISCOVERY_PORT`](crate::version::DISCOVERY_PORT).
//!
//! The phone broadcasts a `Probe` carrying the [`PcId`] it looks for; only that PC answers, by
//! unicast, with a `ProbeReply` telling its QUIC port and connection majors. Same common header as
//! the phase-1 format (`"PC"`, version, kind) with version 2 and new kinds 6/7, so a phase-1
//! responder rejects it cleanly. A reply is never larger than the probe (no amplification) and
//! authenticates nothing: the QUIC handshake does.

use crate::cursor::{Reader, Writer};
use crate::pc_id::PcId;
use crate::version::Majors;
use crate::wire::MAGIC;

/// Common-header version of the discovery datagrams.
pub const DISCOVERY_VERSION: u8 = 2;
const KIND_PROBE: u8 = 6;
const KIND_PROBE_REPLY: u8 = 7;

/// A decoded discovery datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Discovery {
    /// Phone → broadcast: "is the PC with this id here?"
    Probe { pc_id: PcId, nonce: u64 },
    /// PC → phone (unicast): echoes the nonce.
    ProbeReply {
        nonce: u64,
        quic_port: u16,
        majors: Majors,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProbeError {
    #[error("bad magic")]
    BadMagic,
    #[error("unsupported discovery version {0}")]
    UnsupportedVersion(u8),
    #[error("unknown discovery kind {0}")]
    UnknownKind(u8),
    #[error("datagram truncated")]
    Truncated,
    #[error("output buffer too small")]
    BufferTooSmall,
    #[error("majors list must hold 1 to 4 entries")]
    BadMajors,
}

/// Encodes into `out` and returns the number of bytes written.
pub fn encode_discovery(d: &Discovery, out: &mut [u8]) -> Result<usize, ProbeError> {
    let mut w = Writer::new(out);
    let kind = match d {
        Discovery::Probe { .. } => KIND_PROBE,
        Discovery::ProbeReply { .. } => KIND_PROBE_REPLY,
    };
    let written = (|| {
        w.put(&MAGIC)?;
        w.put(&[DISCOVERY_VERSION, kind])?;
        match d {
            Discovery::Probe { pc_id, nonce } => {
                w.put(&pc_id.0)?;
                w.put(&nonce.to_le_bytes())
            }
            Discovery::ProbeReply {
                nonce,
                quic_port,
                majors,
            } => {
                w.put(&nonce.to_le_bytes())?;
                w.put(&quic_port.to_le_bytes())?;
                // `Majors` holds at most 4 entries.
                w.put(&[majors.as_slice().len() as u8])?;
                w.put(majors.as_slice())
            }
        }
    })();
    written.ok_or(ProbeError::BufferTooSmall)?;
    Ok(w.len())
}

/// Decodes one discovery datagram. Trailing bytes after a valid body are ignored.
pub fn decode_discovery(buf: &[u8]) -> Result<Discovery, ProbeError> {
    let mut r = Reader::new(buf);
    let magic = r.array::<2>().ok_or(ProbeError::Truncated)?;
    if magic != MAGIC {
        return Err(ProbeError::BadMagic);
    }
    let version = r.u8().ok_or(ProbeError::Truncated)?;
    if version != DISCOVERY_VERSION {
        return Err(ProbeError::UnsupportedVersion(version));
    }
    match r.u8().ok_or(ProbeError::Truncated)? {
        KIND_PROBE => {
            let pc_id = PcId(r.array().ok_or(ProbeError::Truncated)?);
            let nonce = r.u64().ok_or(ProbeError::Truncated)?;
            Ok(Discovery::Probe { pc_id, nonce })
        }
        KIND_PROBE_REPLY => {
            let nonce = r.u64().ok_or(ProbeError::Truncated)?;
            let quic_port = r.u16().ok_or(ProbeError::Truncated)?;
            let n = usize::from(r.u8().ok_or(ProbeError::Truncated)?);
            if n == 0 || n > Majors::MAX {
                return Err(ProbeError::BadMajors);
            }
            let list = r.take(n).ok_or(ProbeError::Truncated)?;
            let majors = Majors::new(list).ok_or(ProbeError::BadMajors)?;
            Ok(Discovery::ProbeReply {
                nonce,
                quic_port,
                majors,
            })
        }
        other => Err(ProbeError::UnknownKind(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn probe() -> Discovery {
        Discovery::Probe {
            pc_id: PcId([1, 2, 3, 4, 5, 6, 7, 8]),
            nonce: 0x1122_3344_5566_7788,
        }
    }

    fn reply(majors: &[u8]) -> Discovery {
        Discovery::ProbeReply {
            nonce: 42,
            quic_port: 47801,
            majors: Majors::new(majors).unwrap(),
        }
    }

    fn encoded(d: &Discovery) -> Vec<u8> {
        let mut out = [0u8; 64];
        let n = encode_discovery(d, &mut out).unwrap();
        out[..n].to_vec()
    }

    #[test]
    fn round_trip_both() {
        for d in [probe(), reply(&[2]), reply(&[2, 3, 4, 5])] {
            assert_eq!(decode_discovery(&encoded(&d)), Ok(d));
        }
    }

    #[test]
    fn reply_never_larger_than_probe() {
        let p = encoded(&probe());
        assert_eq!(p.len(), 20);
        assert!(encoded(&reply(&[1, 2, 3, 4])).len() <= p.len());
    }

    #[test]
    fn phase1_version_is_unsupported() {
        let mut d = encoded(&probe());
        d[2] = 1;
        assert_eq!(decode_discovery(&d), Err(ProbeError::UnsupportedVersion(1)));
    }

    #[test]
    fn bad_magic_and_unknown_kind() {
        let mut d = encoded(&probe());
        d[0] = b'X';
        assert_eq!(decode_discovery(&d), Err(ProbeError::BadMagic));
        let mut d = encoded(&probe());
        d[3] = 2;
        assert_eq!(decode_discovery(&d), Err(ProbeError::UnknownKind(2)));
    }

    #[test]
    fn majors_count_zero_or_over_4_is_bad_majors() {
        let mut d = encoded(&reply(&[2]));
        // Header 4 + nonce 8 + port 2: n_majors is byte 14.
        d[14] = 0;
        assert_eq!(decode_discovery(&d), Err(ProbeError::BadMajors));
        d[14] = 5;
        d.extend_from_slice(&[2, 2, 2, 2]);
        assert_eq!(decode_discovery(&d), Err(ProbeError::BadMajors));
    }

    #[test]
    fn truncated_at_every_length() {
        for d in [probe(), reply(&[2, 3])] {
            let bytes = encoded(&d);
            for len in 0..bytes.len() {
                assert_eq!(
                    decode_discovery(&bytes[..len]),
                    Err(ProbeError::Truncated),
                    "prefix {len}"
                );
            }
        }
    }

    #[test]
    fn small_buffer_is_reported() {
        let mut out = [0u8; 19];
        assert_eq!(
            encode_discovery(&probe(), &mut out),
            Err(ProbeError::BufferTooSmall)
        );
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _ = decode_discovery(&bytes);
        }
    }
}
