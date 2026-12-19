//! PC id (§5.1): a short, opaque, stable name for a PC identity, used by discovery (mDNS
//! instance name, probe) so the phone can recognise its PC without the PC revealing anything
//! about the user.

use sha2::{Digest, Sha256};

const DOMAIN: &[u8] = b"pcphonic-pc-id";
/// RFC 4648 base32 alphabet, lowercase.
const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
/// 64 bits in 5-bit characters.
const TEXT_LEN: usize = 13;

/// First 8 bytes of SHA-256(`"pcphonic-pc-id"` ‖ certificate fingerprint).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct PcId(pub [u8; 8]);

impl PcId {
    pub fn from_fingerprint(fp: &[u8; 32]) -> Self {
        let digest = Sha256::new()
            .chain_update(DOMAIN)
            .chain_update(fp)
            .finalize();
        let mut id = [0u8; 8];
        id.copy_from_slice(&digest[..8]);
        Self(id)
    }

    /// 13 lowercase base32 characters (RFC 4648 alphabet, no padding).
    pub fn to_text(&self) -> String {
        let v = u64::from_be_bytes(self.0);
        (0..TEXT_LEN)
            .map(|i| {
                // Character i holds bits [63 - 5i, 59 - 5i]; the last one has a zero pad bit.
                let shift = 64 - 5 * (i as i32 + 1);
                let bits = if shift >= 0 { v >> shift } else { v << -shift };
                char::from(ALPHABET[(bits & 0x1f) as usize])
            })
            .collect()
    }

    /// Parses the canonical form written by [`PcId::to_text`] (lowercase, unused bit zero).
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() != TEXT_LEN {
            return None;
        }
        let mut acc: u128 = 0;
        for &c in bytes {
            let value = ALPHABET.iter().position(|&a| a == c)?;
            acc = (acc << 5) | value as u128;
        }
        // 65 bits were read: the lowest one is padding and must be zero.
        if acc & 1 != 0 {
            return None;
        }
        Some(Self(((acc >> 1) as u64).to_be_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn known_answer() {
        let id = PcId::from_fingerprint(&[0xab; 32]);
        assert_eq!(id.0, [0x7f, 0x1b, 0xff, 0x58, 0x14, 0xfb, 0x6a, 0x40]);
        assert_eq!(id.to_text(), "p4n76wau7nvea");
    }

    #[test]
    fn rejects_malformed_text() {
        for bad in [
            "",
            "p4n76wau7nve",
            "p4n76wau7nveaa",
            "P4N76WAU7NVEA",
            "p4n76wau7nve1",
            // Last character carries 4 bits: a set padding bit is not canonical.
            "p4n76wau7nveb",
        ] {
            assert_eq!(PcId::parse(bad), None, "{bad:?}");
        }
    }

    proptest! {
        #[test]
        fn text_round_trip(bytes in any::<[u8; 8]>()) {
            let id = PcId(bytes);
            let text = id.to_text();
            prop_assert_eq!(text.len(), 13);
            prop_assert_eq!(PcId::parse(&text), Some(id));
        }
    }
}
