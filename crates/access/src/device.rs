//! Device identity, role and display name. `Debug` never prints keys or names (§6.4 "Logs").

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::AccessError;

/// A device's identity: SHA-256 of its pinned certificate (shared contract).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DeviceKey(pub [u8; 32]);

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceKey(..)")
    }
}

/// What kind of device this is. Only phones start sessions and send input (§14.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    /// A phone: may view, and send input when it is an administrator.
    Phone,
    /// A TV or other screen: shows a session, never starts one.
    Screen,
    /// A car screen: shows a session, never starts one.
    Car,
}

/// The name the user gave a device ("Pixel de Ana"). Personal data: never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DisplayName(String);

impl DisplayName {
    /// Wraps a name.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// The name, for the UI only.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DisplayName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DisplayName(..)")
    }
}

/// The fixed DER prefix of a P-256 SubjectPublicKeyInfo (`id-ecPublicKey`, `prime256v1`, then the
/// BIT STRING header of a 65-byte uncompressed point).
const P256_SPKI_PREFIX: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];
/// Length of an uncompressed P-256 point `0x04 ‖ X ‖ Y`.
const POINT_LEN: usize = 65;

/// An administrator phone's public key (§6.6): an uncompressed P-256 point. The private key lives
/// in the phone's Android Keystore, locked behind biometrics or the device PIN.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<u8>", into = "Vec<u8>")]
pub struct AdminPublicKey([u8; POINT_LEN]);

impl AdminPublicKey {
    /// Parses exactly the 91-byte P-256 SubjectPublicKeyInfo that Android `PublicKey.getEncoded()`
    /// returns. Anything else (another curve, a compressed point, a bare point) is refused.
    ///
    /// # Errors
    /// [`AccessError::InvalidPublicKey`] for any other input.
    pub fn from_spki_der(der: &[u8]) -> Result<Self, AccessError> {
        let point = der
            .strip_prefix(P256_SPKI_PREFIX.as_slice())
            .ok_or(AccessError::InvalidPublicKey)?;
        Self::from_point(point)
    }

    /// The uncompressed point, for signature verification.
    pub(crate) fn point(&self) -> &[u8; POINT_LEN] {
        &self.0
    }

    fn from_point(point: &[u8]) -> Result<Self, AccessError> {
        let point: [u8; POINT_LEN] = point
            .try_into()
            .map_err(|_| AccessError::InvalidPublicKey)?;
        if point[0] != 0x04 {
            return Err(AccessError::InvalidPublicKey);
        }
        Ok(Self(point))
    }
}

impl TryFrom<Vec<u8>> for AdminPublicKey {
    type Error = AccessError;

    fn try_from(point: Vec<u8>) -> Result<Self, Self::Error> {
        Self::from_point(&point)
    }
}

impl From<AdminPublicKey> for Vec<u8> {
    fn from(key: AdminPublicKey) -> Self {
        key.0.to_vec()
    }
}

impl fmt::Debug for AdminPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AdminPublicKey(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_keys_and_names() {
        let k = format!("{:?}", DeviceKey([0xAB; 32]));
        assert!(
            !k.contains("ab") && !k.contains("AB") && !k.contains("171"),
            "{k}"
        );
        let n = format!("{:?}", DisplayName::new("Pixel de Ana"));
        assert!(!n.contains("Pixel"), "{n}");
        assert_eq!(DisplayName::new("Pixel de Ana").as_str(), "Pixel de Ana");
    }
}
