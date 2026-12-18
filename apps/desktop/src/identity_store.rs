//! The PC's identity at rest (spec §3.4): `identity.key` (PKCS#8, DPAPI-protected) and
//! `identity.crt` (DER, public). Created lazily on first use; never silently replaced, because
//! every paired phone pins this certificate.

use std::path::Path;

use anyhow::Context as _;
use pcphonic_transport::Identity;

use crate::paths::{DataDir, file_name, read_capped, write_atomic};
use crate::secure_store;

/// Largest identity file read: a P-256 key or certificate (and DPAPI's wrapping) is well under
/// 2 KiB.
const MAX_FILE_BYTES: u64 = 64 * 1024;

/// What to tell the user when the stored identity cannot be used.
const RESET_HINT: &str = "run `pcphonic-desktop reset` to start over (every phone will have to \
                          scan the code again)";

/// Loads the PC's identity, creating it the first time.
///
/// A damaged, foreign (another Windows user or PC) or half-present identity is an error, never
/// replaced: a new identity would silently disconnect every paired phone.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by `run`/`pair`, wired in task 5b")
)]
pub fn load_or_create(dir: &DataDir) -> anyhow::Result<Identity> {
    let (key_path, crt_path) = (dir.identity_key(), dir.identity_crt());
    match (exists(&key_path)?, exists(&crt_path)?) {
        (true, true) => load(&key_path, &crt_path),
        (false, false) => create(dir),
        (key, _) => {
            let missing = if key { "identity.crt" } else { "identity.key" };
            anyhow::bail!("the PC's identity is incomplete ({missing} is missing); {RESET_HINT}")
        }
    }
}

/// Deletes the identity (`reset`). Missing files are fine.
pub fn delete(dir: &DataDir) -> anyhow::Result<()> {
    for path in [dir.identity_key(), dir.identity_crt()] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| format!("cannot delete {}", file_name(&path)));
            }
        }
    }
    Ok(())
}

fn exists(path: &Path) -> anyhow::Result<bool> {
    path.try_exists()
        .with_context(|| format!("cannot check {}", file_name(path)))
}

fn read(path: &Path) -> anyhow::Result<Vec<u8>> {
    read_capped(path, MAX_FILE_BYTES)
        .with_context(|| format!("cannot read {}; {RESET_HINT}", file_name(path)))
}

fn load(key_path: &Path, crt_path: &Path) -> anyhow::Result<Identity> {
    let mut key = secure_store::unprotect(&read(key_path)?)
        .with_context(|| format!("identity.key cannot be unlocked; {RESET_HINT}"))?;
    let cert = read(crt_path)?;
    // Moves the key bytes out without copying them; `from_parts` takes ownership and zeroizes.
    Identity::from_parts(std::mem::take(&mut *key), cert).map_err(|_| {
        anyhow::anyhow!(
            "identity.key and identity.crt are damaged or do not belong together; {RESET_HINT}"
        )
    })
}

fn create(dir: &DataDir) -> anyhow::Result<Identity> {
    let id = Identity::generate().context("cannot create the PC's identity")?;
    let blob = secure_store::protect(id.key_pkcs8())?;
    dir.ensure()?;
    // Key first: a crash in between leaves "identity.crt is missing", reported, not guessed at.
    write_atomic(&dir.identity_key(), &blob)?;
    write_atomic(&dir.identity_crt(), id.cert_der())?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> (tempfile::TempDir, DataDir) {
        let t = tempfile::tempdir().unwrap();
        let d = DataDir::at(t.path().join("PCphonic"));
        (t, d)
    }

    #[cfg(windows)]
    #[test]
    fn identity_persists_across_loads() {
        let (_t, d) = temp();
        let a = load_or_create(&d).unwrap();
        let b = load_or_create(&d).unwrap();
        assert_eq!(a.fingerprint(), b.fingerprint());
        assert_eq!(a.key_pkcs8(), b.key_pkcs8());
        assert!(d.identity_key().exists() && d.identity_crt().exists());
    }

    #[cfg(windows)]
    #[test]
    fn key_file_is_not_plain_pkcs8() {
        let (_t, d) = temp();
        let id = load_or_create(&d).unwrap();
        let on_disk = std::fs::read(d.identity_key()).unwrap();
        assert_ne!(on_disk, id.key_pkcs8());
        assert!(
            !on_disk
                .windows(id.key_pkcs8().len())
                .any(|w| w == id.key_pkcs8()),
            "plain key inside the file"
        );
        assert_eq!(std::fs::read(d.identity_crt()).unwrap(), id.cert_der());
    }

    #[cfg(windows)]
    #[test]
    fn corrupted_key_is_an_error_not_a_new_identity() {
        let (_t, d) = temp();
        let id = load_or_create(&d).unwrap();
        std::fs::write(d.identity_key(), b"garbage").unwrap();
        let err = format!("{:#}", load_or_create(&d).unwrap_err());
        assert!(
            err.contains("identity.key") && err.contains("reset"),
            "{err}"
        );
        assert_eq!(std::fs::read(d.identity_key()).unwrap(), b"garbage");
        assert_eq!(std::fs::read(d.identity_crt()).unwrap(), id.cert_der());
    }

    #[cfg(windows)]
    #[test]
    fn mismatched_certificate_is_an_error() {
        let (_t, d) = temp();
        load_or_create(&d).unwrap();
        let other = Identity::generate().unwrap();
        std::fs::write(d.identity_crt(), other.cert_der()).unwrap();
        let err = format!("{:#}", load_or_create(&d).unwrap_err());
        assert!(err.contains("reset"), "{err}");
    }

    #[test]
    fn half_an_identity_is_an_error() {
        let (_t, d) = temp();
        d.ensure().unwrap();
        std::fs::write(d.identity_crt(), b"cert").unwrap();
        let err = format!("{:#}", load_or_create(&d).unwrap_err());
        assert!(
            err.contains("identity.key") && err.contains("reset"),
            "{err}"
        );
        assert!(!d.identity_key().exists());
    }

    #[cfg(windows)]
    #[test]
    fn delete_removes_both_files_and_tolerates_missing() {
        let (_t, d) = temp();
        let a = load_or_create(&d).unwrap();
        delete(&d).unwrap();
        assert!(!d.identity_key().exists() && !d.identity_crt().exists());
        delete(&d).unwrap();
        let b = load_or_create(&d).unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn delete_on_a_missing_folder_is_fine() {
        let (_t, d) = temp();
        delete(&d).unwrap();
    }
}
