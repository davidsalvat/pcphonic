//! Contents of the pairing QR code.
//!
//! The QR is an https link (App Link): if the app is not installed it opens Google Play,
//! and if it is, the app receives it and connects. Format:
//!
//! `https://pcphonic.app/p#v=1&ips=192.168.1.20,192.168.42.10&port=48900&fp=<64 hex>&t=<32 hex>`
//!
//! The data goes in the fragment (`#`) so the browser never sends it to any server.

use std::fmt;
use std::net::IpAddr;

use thiserror::Error;

pub const PAIRING_BASE: &str = "https://pcphonic.app/p#";
pub const PAIRING_VERSION: u8 = 1;

/// Everything the phone needs to find the PC and verify that it is the genuine one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingInfo {
    /// Local addresses of the PC, in order of preference.
    pub ips: Vec<IpAddr>,
    pub port: u16,
    /// SHA-256 of the PC's certificate. The phone will only accept that certificate.
    pub cert_fingerprint: [u8; 32],
    /// One-time token (128 bits). It expires and is invalidated once used.
    pub token: [u8; 16],
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PairingError {
    #[error("the link is not a pcphonic link")]
    NotOurs,
    #[error("unsupported pairing version: {0}")]
    UnsupportedVersion(String),
    #[error("missing field `{0}`")]
    Missing(&'static str),
    #[error("invalid field `{0}`")]
    Invalid(&'static str),
}

impl PairingInfo {
    pub fn to_uri(&self) -> String {
        self.to_string()
    }

    pub fn parse(uri: &str) -> Result<Self, PairingError> {
        let query = uri
            .trim()
            .strip_prefix(PAIRING_BASE)
            .ok_or(PairingError::NotOurs)?;

        let (mut v, mut ips, mut port, mut fp, mut t) = (None, None, None, None, None);
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (k, val) = pair.split_once('=').unwrap_or((pair, ""));
            match k {
                "v" => v = Some(val),
                "ips" => ips = Some(val),
                "port" => port = Some(val),
                "fp" => fp = Some(val),
                "t" => t = Some(val),
                _ => {} // unknown fields: ignored for forward compatibility
            }
        }

        let v = v.ok_or(PairingError::Missing("v"))?;
        if v != PAIRING_VERSION.to_string() {
            return Err(PairingError::UnsupportedVersion(v.to_owned()));
        }

        let ips = ips
            .ok_or(PairingError::Missing("ips"))?
            .split(',')
            .map(|s| {
                s.parse::<IpAddr>()
                    .map_err(|_| PairingError::Invalid("ips"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if ips.is_empty() {
            return Err(PairingError::Invalid("ips"));
        }

        let port = port
            .ok_or(PairingError::Missing("port"))?
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or(PairingError::Invalid("port"))?;

        Ok(Self {
            ips,
            port,
            cert_fingerprint: decode_hex(fp.ok_or(PairingError::Missing("fp"))?, "fp")?,
            token: decode_hex(t.ok_or(PairingError::Missing("t"))?, "t")?,
        })
    }
}

impl fmt::Display for PairingInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ips = self
            .ips
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        write!(
            f,
            "{PAIRING_BASE}v={PAIRING_VERSION}&ips={ips}&port={}&fp={}&t={}",
            self.port,
            encode_hex(&self.cert_fingerprint),
            encode_hex(&self.token)
        )
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_hex<const N: usize>(s: &str, field: &'static str) -> Result<[u8; N], PairingError> {
    let s = s.as_bytes();
    if s.len() != N * 2 {
        return Err(PairingError::Invalid(field));
    }
    let mut out = [0u8; N];
    for (i, chunk) in s.chunks_exact(2).enumerate() {
        let hi = hex_val(chunk[0]).ok_or(PairingError::Invalid(field))?;
        let lo = hex_val(chunk[1]).ok_or(PairingError::Invalid(field))?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PairingInfo {
        PairingInfo {
            ips: vec!["192.168.1.20".parse().unwrap(), "fe80::1".parse().unwrap()],
            port: 48900,
            cert_fingerprint: [0xab; 32],
            token: [0x07; 16],
        }
    }

    #[test]
    fn round_trip() {
        let info = sample();
        assert_eq!(PairingInfo::parse(&info.to_uri()), Ok(info));
    }

    #[test]
    fn rejects_foreign_links() {
        assert_eq!(
            PairingInfo::parse("https://example.com/p#v=1"),
            Err(PairingError::NotOurs)
        );
    }

    #[test]
    fn rejects_future_version() {
        let uri = sample().to_uri().replace("v=1", "v=9");
        assert_eq!(
            PairingInfo::parse(&uri),
            Err(PairingError::UnsupportedVersion("9".into()))
        );
    }

    #[test]
    fn rejects_short_fingerprint() {
        let uri = sample().to_uri().replace(&"ab".repeat(32), "abcd");
        assert_eq!(PairingInfo::parse(&uri), Err(PairingError::Invalid("fp")));
    }

    #[test]
    fn rejects_port_zero() {
        let uri = sample().to_uri().replace("port=48900", "port=0");
        assert_eq!(PairingInfo::parse(&uri), Err(PairingError::Invalid("port")));
    }

    #[test]
    fn ignores_unknown_fields() {
        let uri = format!("{}&new=1", sample().to_uri());
        assert_eq!(PairingInfo::parse(&uri), Ok(sample()));
    }
}
