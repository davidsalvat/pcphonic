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

    /// Compares the stored identity (`self`) with the executable just found (`seen`):
    /// a moved executable, a changed signer, a signature gained or lost, or an unsigned file whose
    /// content changed asks again on the PC; a signed file updated by the same signer keeps its
    /// grants.
    #[must_use]
    pub fn compare(&self, seen: &AppIdentity) -> AppCheck {
        if self.path != seen.path {
            return AppCheck::AskAgain;
        }
        match (&self.signer, &seen.signer) {
            (Some(a), Some(b)) if a == b => {
                if self.hash == seen.hash {
                    AppCheck::Same
                } else {
                    AppCheck::Updated
                }
            }
            (None, None) if self.hash == seen.hash => AppCheck::Same,
            _ => AppCheck::AskAgain,
        }
    }
}

/// The result of checking a shared application's executable against the stored identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppCheck {
    /// Nothing changed.
    Same,
    /// Same path and signer, new content (a game update): grants kept, hash replaced.
    Updated,
    /// Anything else: every `Yes` grant for this application becomes `Ask`.
    AskAgain,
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
