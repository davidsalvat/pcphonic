//! Contents of the pairing QR code, format v2 (§3.1).
//!
//! The QR is an https link (App Link): if the app is not installed it opens Google Play, and if it
//! is, the app receives it. The data goes in the fragment (`#`), so a browser never sends it to
//! any server:
//!
//! `https://pcphonic.app/p#<base64url, no padding, of the binary payload>`
//!
//! Binary payload, integers little-endian:
//!
//! | field | size | meaning |
//! |---|---|---|
//! | `format` | 1 | `2` (`1` was a key=value text format that never shipped: reserved, rejected) |
//! | `fp` | 32 | SHA-256 of the PC certificate DER |
//! | `token` | 16 | single-use pairing token |
//! | `port` | 2 | PC QUIC port, non-zero |
//! | `n_addr` | 1 | 1..=3 |
//! | `addr` × n | 5 or 17 | tag `4` + 4 bytes or tag `6` + 16 bytes; LAN addresses only ([`is_lan_addr`]) |
//! | extensions | rest | TLV `type u8, len u8, value`; unknown types skipped. Type 1 = connection majors (1–4 entries; any other count is skipped) |
//!
//! Limits: payload ≤ 255 bytes, base64 text ≤ 344 characters.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use thiserror::Error;

use crate::cursor::Reader;
use crate::pc_id::PcId;
use crate::version::Majors;

pub const PAIRING_BASE: &str = "https://pcphonic.app/p#";
/// QR payload format written by this build (independent of the connection major).
pub const PAIRING_FORMAT: u8 = 2;
/// Most PC addresses one QR carries.
pub const MAX_PAIRING_ADDRS: usize = 3;
/// Largest decoded payload.
const MAX_PAYLOAD: usize = 255;
/// Largest base64 text after [`PAIRING_BASE`].
const MAX_TEXT: usize = 344;
const ADDR_V4: u8 = 4;
const ADDR_V6: u8 = 6;
/// Extension TLV: supported connection majors (`u8` list).
const EXT_MAJORS: u8 = 1;

/// Everything the phone needs to find the PC and verify that it is the genuine one.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingInfo {
    /// SHA-256 of the PC's certificate. The phone will only accept that certificate.
    pub cert_fingerprint: [u8; 32],
    /// Single-use pairing token (128 bits).
    pub token: [u8; 16],
    /// PC QUIC port.
    pub port: u16,
    /// LAN addresses of the PC, in order of preference (1 to 3).
    pub addrs: Vec<IpAddr>,
    /// Connection majors the PC supports (extension TLV type 1), if the QR carries them.
    pub majors: Option<Majors>,
}

/// `Debug` never prints the fingerprint, token or addresses, so a logged value or a panic leaks none.
impl fmt::Debug for PairingInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingInfo")
            .field("addrs", &self.addrs.len())
            .field("majors", &self.majors)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum PairingError {
    #[error("the link is not a pcphonic link")]
    NotOurs,
    /// The QR comes from a different (usually newer) PC app.
    #[error("unsupported pairing format {0}")]
    UnsupportedVersion(u8),
    #[error("the pairing code is damaged")]
    Invalid,
}

impl PairingInfo {
    /// The link to put in the QR. Fails with `Invalid` for anything [`PairingInfo::parse`]
    /// would reject (port 0, 0 or more than 3 addresses, a non-LAN address).
    pub fn to_uri(&self) -> Result<String, PairingError> {
        if self.port == 0
            || self.addrs.is_empty()
            || self.addrs.len() > MAX_PAIRING_ADDRS
            || !self.addrs.iter().all(|a| is_lan_addr(*a))
        {
            return Err(PairingError::Invalid);
        }
        let mut p = Vec::with_capacity(MAX_PAYLOAD);
        p.push(PAIRING_FORMAT);
        p.extend_from_slice(&self.cert_fingerprint);
        p.extend_from_slice(&self.token);
        p.extend_from_slice(&self.port.to_le_bytes());
        // At most MAX_PAIRING_ADDRS (3).
        p.push(self.addrs.len() as u8);
        for addr in &self.addrs {
            match addr {
                IpAddr::V4(v4) => {
                    p.push(ADDR_V4);
                    p.extend_from_slice(&v4.octets());
                }
                IpAddr::V6(v6) => {
                    p.push(ADDR_V6);
                    p.extend_from_slice(&v6.octets());
                }
            }
        }
        if let Some(majors) = &self.majors {
            let list = majors.as_slice();
            p.push(EXT_MAJORS);
            // At most 4 entries.
            p.push(list.len() as u8);
            p.extend_from_slice(list);
        }
        Ok(format!("{PAIRING_BASE}{}", URL_SAFE_NO_PAD.encode(&p)))
    }

    pub fn parse(uri: &str) -> Result<Self, PairingError> {
        use PairingError::Invalid;
        let text = uri
            .strip_prefix(PAIRING_BASE)
            .ok_or(PairingError::NotOurs)?;
        if text.len() > MAX_TEXT {
            return Err(Invalid);
        }
        let payload = URL_SAFE_NO_PAD.decode(text).map_err(|_| Invalid)?;
        if payload.len() > MAX_PAYLOAD {
            return Err(Invalid);
        }
        let mut r = Reader::new(&payload);
        match r.u8().ok_or(Invalid)? {
            PAIRING_FORMAT => {}
            0 => return Err(Invalid),
            other => return Err(PairingError::UnsupportedVersion(other)),
        }
        let cert_fingerprint = r.array().ok_or(Invalid)?;
        let token = r.array().ok_or(Invalid)?;
        let port = r.u16().filter(|p| *p != 0).ok_or(Invalid)?;
        let n_addr = usize::from(r.u8().ok_or(Invalid)?);
        if n_addr == 0 || n_addr > MAX_PAIRING_ADDRS {
            return Err(Invalid);
        }
        let mut addrs = Vec::with_capacity(n_addr);
        for _ in 0..n_addr {
            let addr = match r.u8().ok_or(Invalid)? {
                ADDR_V4 => IpAddr::V4(Ipv4Addr::from(r.array::<4>().ok_or(Invalid)?)),
                ADDR_V6 => IpAddr::V6(Ipv6Addr::from(r.array::<16>().ok_or(Invalid)?)),
                _ => return Err(Invalid),
            };
            if !is_lan_addr(addr) {
                return Err(Invalid);
            }
            addrs.push(addr);
        }
        let mut majors = None;
        while !r.is_empty() {
            let ext = r.u8().ok_or(Invalid)?;
            let len = usize::from(r.u8().ok_or(Invalid)?);
            let value = r.take(len).ok_or(Invalid)?;
            // A majors list with 0 or more than 4 entries is skipped like an unknown extension.
            if let (EXT_MAJORS, Some(list)) = (ext, Majors::new(value)) {
                majors = Some(list);
            }
        }
        Ok(Self {
            cert_fingerprint,
            token,
            port,
            addrs,
            majors,
        })
    }

    /// Discovery id of the PC this QR belongs to.
    pub fn pc_id(&self) -> PcId {
        PcId::from_fingerprint(&self.cert_fingerprint)
    }
}

/// Private LAN address a PC may advertise: 10/8, 172.16/12, 192.168/16, 100.64/10 (CGNAT, also
/// some hotspots) and fc00::/7 (ULA). Never loopback, link-local or public addresses.
pub fn is_lan_addr(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private() || (a == 100 && (b & 0xc0) == 64)
        }
        IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn sample() -> PairingInfo {
        PairingInfo {
            cert_fingerprint: [0xab; 32],
            token: [0x07; 16],
            port: 47801,
            addrs: vec![ip("192.168.1.20"), ip("fd00::1")],
            majors: Majors::new(&[2]),
        }
    }

    fn payload_of(info: &PairingInfo) -> Vec<u8> {
        let uri = info.to_uri().unwrap();
        URL_SAFE_NO_PAD
            .decode(uri.strip_prefix(PAIRING_BASE).unwrap())
            .unwrap()
    }

    fn uri_of(payload: &[u8]) -> String {
        format!("{PAIRING_BASE}{}", URL_SAFE_NO_PAD.encode(payload))
    }

    /// Byte offset of `n_addr` in the payload: format 1 + fp 32 + token 16 + port 2.
    const N_ADDR: usize = 51;

    fn lan_addr() -> impl Strategy<Value = IpAddr> {
        prop_oneof![
            any::<[u8; 3]>().prop_map(|b| IpAddr::V4(Ipv4Addr::new(10, b[0], b[1], b[2]))),
            (16u8..=31, any::<[u8; 2]>())
                .prop_map(|(s, b)| IpAddr::V4(Ipv4Addr::new(172, s, b[0], b[1]))),
            any::<[u8; 2]>().prop_map(|b| IpAddr::V4(Ipv4Addr::new(192, 168, b[0], b[1]))),
            (64u8..=127, any::<[u8; 2]>())
                .prop_map(|(s, b)| IpAddr::V4(Ipv4Addr::new(100, s, b[0], b[1]))),
            (0xfc00u16..=0xfdff, any::<[u16; 7]>()).prop_map(|(h, r)| IpAddr::V6(Ipv6Addr::new(
                h, r[0], r[1], r[2], r[3], r[4], r[5], r[6]
            ))),
        ]
    }

    fn majors() -> impl Strategy<Value = Option<Majors>> {
        proptest::option::of(
            proptest::collection::vec(any::<u8>(), 1..=4).prop_map(|v| Majors::new(&v).unwrap()),
        )
    }

    proptest! {
        #[test]
        fn round_trip(
            cert_fingerprint in any::<[u8; 32]>(),
            token in any::<[u8; 16]>(),
            port in 1..=u16::MAX,
            addrs in proptest::collection::vec(lan_addr(), 1..=MAX_PAIRING_ADDRS),
            majors in majors(),
        ) {
            let info = PairingInfo { cert_fingerprint, token, port, addrs, majors };
            let uri = info.to_uri().unwrap();
            prop_assert_eq!(PairingInfo::parse(&uri), Ok(info));
        }
    }

    #[test]
    fn three_ipv4_uri_is_113_chars() {
        let info = PairingInfo {
            addrs: vec![ip("192.168.1.20"), ip("10.0.0.2"), ip("172.20.10.3")],
            majors: None,
            ..sample()
        };
        assert_eq!(info.to_uri().unwrap().len(), 113);
    }

    #[test]
    fn three_ipv6_uri_is_at_most_161_chars() {
        let info = PairingInfo {
            addrs: vec![ip("fd00::1"), ip("fd12:3456::2"), ip("fc00::3")],
            majors: None,
            ..sample()
        };
        assert!(info.to_uri().unwrap().len() <= 161);
    }

    #[test]
    fn pc_id_comes_from_the_fingerprint() {
        assert_eq!(sample().pc_id(), PcId::from_fingerprint(&[0xab; 32]));
    }

    #[test]
    fn rejection_table() {
        use PairingError::*;
        let good = payload_of(&sample());
        let with = |f: &dyn Fn(&mut Vec<u8>)| {
            let mut p = good.clone();
            f(&mut p);
            uri_of(&p)
        };
        let addr_at = |tag: u8, bytes: &[u8]| {
            with(&|p: &mut Vec<u8>| {
                p.truncate(N_ADDR);
                p.push(1);
                p.push(tag);
                p.extend_from_slice(bytes);
            })
        };
        // 256 bytes (one over the limit) but only 342 base64 chars: hits the payload check, not the text one.
        let mut long = good.clone();
        long.extend_from_slice(&[9, (MAX_PAYLOAD + 1 - good.len() - 2) as u8]);
        long.resize(MAX_PAYLOAD + 1, 0);
        assert!(URL_SAFE_NO_PAD.encode(&long).len() <= MAX_TEXT);
        let cases: Vec<(&str, String, PairingError)> = vec![
            (
                "foreign prefix",
                "https://example.com/p#AgAA".into(),
                NotOurs,
            ),
            ("bad base64", format!("{PAIRING_BASE}!!!!"), Invalid),
            ("base64 padding", format!("{}=", uri_of(&good)), Invalid),
            ("payload over 255 bytes", uri_of(&long), Invalid),
            (
                "text over 344 chars",
                format!("{PAIRING_BASE}{}", "A".repeat(348)),
                Invalid,
            ),
            ("empty payload", PAIRING_BASE.into(), Invalid),
            ("short payload", with(&|p| p.truncate(40)), Invalid),
            ("n_addr 0", with(&|p| p[N_ADDR] = 0), Invalid),
            ("n_addr 4", with(&|p| p[N_ADDR] = 4), Invalid),
            (
                "port 0",
                with(&|p| p[49..51].copy_from_slice(&[0, 0])),
                Invalid,
            ),
            ("tag 5", with(&|p| p[N_ADDR + 1] = 5), Invalid),
            ("link-local", addr_at(4, &[169, 254, 1, 1]), Invalid),
            ("public", addr_at(4, &[8, 8, 8, 8]), Invalid),
            ("loopback", addr_at(4, &[127, 0, 0, 1]), Invalid),
            ("v6 link-local", addr_at(6, &ip_bytes("fe80::1")), Invalid),
            ("v6 loopback", addr_at(6, &ip_bytes("::1")), Invalid),
            (
                "truncated address",
                with(&|p| p.truncate(N_ADDR + 3)),
                Invalid,
            ),
            ("truncated TLV header", with(&|p| p.push(9)), Invalid),
            (
                "truncated TLV value",
                with(&|p| p.extend_from_slice(&[9, 3, 0])),
                Invalid,
            ),
            ("format 0", with(&|p| p[0] = 0), Invalid),
            ("format 1", with(&|p| p[0] = 1), UnsupportedVersion(1)),
            ("format 3", with(&|p| p[0] = 3), UnsupportedVersion(3)),
        ];
        for (name, uri, expected) in cases {
            assert_eq!(PairingInfo::parse(&uri), Err(expected), "{name}");
        }
    }

    fn ip_bytes(s: &str) -> [u8; 16] {
        match ip(s) {
            IpAddr::V6(v6) => v6.octets(),
            IpAddr::V4(_) => unreachable!(),
        }
    }

    #[test]
    fn unknown_extension_is_skipped() {
        let mut p = payload_of(&PairingInfo {
            majors: None,
            ..sample()
        });
        // Unknown TLV type 9, then the majors TLV.
        p.extend_from_slice(&[9, 3, 0xaa, 0xbb, 0xcc, 1, 1, 2]);
        assert_eq!(PairingInfo::parse(&uri_of(&p)), Ok(sample()));
    }

    #[test]
    fn malformed_majors_extension_is_skipped() {
        let base = payload_of(&PairingInfo {
            majors: None,
            ..sample()
        });
        let expected = PairingInfo {
            majors: None,
            ..sample()
        };
        for ext in [&[1u8, 0][..], &[1, 5, 2, 2, 2, 2, 2][..]] {
            let mut p = base.clone();
            p.extend_from_slice(ext);
            assert_eq!(
                PairingInfo::parse(&uri_of(&p)),
                Ok(expected.clone()),
                "{ext:?}"
            );
        }
        // A valid majors TLV after a malformed one still counts.
        let mut p = base.clone();
        p.extend_from_slice(&[1, 0, 1, 1, 2]);
        assert_eq!(PairingInfo::parse(&uri_of(&p)), Ok(sample()));
    }

    #[test]
    fn to_uri_rejects_public_address() {
        let mut info = sample();
        info.addrs.push(ip("8.8.8.8"));
        assert_eq!(info.to_uri(), Err(PairingError::Invalid));
        let bad = |f: &dyn Fn(&mut PairingInfo)| {
            let mut i = sample();
            f(&mut i);
            i.to_uri()
        };
        assert_eq!(bad(&|i| i.port = 0), Err(PairingError::Invalid));
        assert_eq!(bad(&|i| i.addrs.clear()), Err(PairingError::Invalid));
        assert_eq!(
            bad(&|i| i.addrs = vec![ip("10.0.0.1"); 4]),
            Err(PairingError::Invalid)
        );
    }

    #[test]
    fn debug_hides_secrets_and_addresses() {
        let text = format!("{:?}", sample());
        for secret in ["ab, ab", "171", "7, 7", "192", "fd00", "47801"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    }

    #[test]
    fn lan_addresses() {
        for yes in [
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "fc00::1",
            "fdff::1",
        ] {
            assert!(is_lan_addr(ip(yes)), "{yes}");
        }
        for no in [
            "127.0.0.1",
            "169.254.1.1",
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "::1",
            "fe80::1",
            "2001:db8::1",
            "::ffff:192.168.1.1",
        ] {
            assert!(!is_lan_addr(ip(no)), "{no}");
        }
    }
}
