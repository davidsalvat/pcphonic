//! Device identity, role and display name. `Debug` never prints keys or names (§6.4 "Logs").

use std::fmt;

use serde::{Deserialize, Serialize};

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
