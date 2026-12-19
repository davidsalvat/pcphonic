//! Shared applications and their identity (§6.4 "A game update replaces the executable").

use std::fmt;

use serde::{Deserialize, Serialize};

/// A shared application, numbered by the PC. Ids are never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AppId(pub u32);

/// What identifies a shared application's executable: its path, its code signer (if signed) and
/// the SHA-256 of the file. Personal data (paths name users and games): never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppIdentity {
    path: String,
    signer: Option<String>,
    hash: [u8; 32],
}

impl AppIdentity {
    /// The path is stored ASCII-lowercased with `/` turned into `\`: Windows paths are
    /// case-insensitive and accept both separators.
    #[must_use]
    pub fn new(path: &str, signer: Option<&str>, hash: [u8; 32]) -> Self {
        Self {
            path: normalize_path(path),
            signer: signer.map(str::to_owned),
            hash,
        }
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }
}

fn normalize_path(path: &str) -> String {
    path.chars()
        .map(|c| {
            if c == '/' {
                '\\'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}

impl fmt::Debug for AppIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AppIdentity(..)")
    }
}
