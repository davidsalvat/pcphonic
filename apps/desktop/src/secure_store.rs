//! Secrets at rest with DPAPI, user scope (spec §3.4): only this Windows user on this PC can
//! unprotect them. The only module of the desktop app allowed to use `unsafe` (Win32 FFI).

#![allow(unsafe_code)]

use zeroize::Zeroizing;

/// Encrypts `plain` for the current Windows user.
pub fn protect(plain: &[u8]) -> anyhow::Result<Vec<u8>> {
    imp::protect(plain)
}

/// Decrypts a blob made by [`protect`] for the current Windows user. The result is zeroized
/// on drop, and DPAPI's own copy is wiped before it is freed.
pub fn unprotect(blob: &[u8]) -> anyhow::Result<Zeroizing<Vec<u8>>> {
    imp::unprotect(blob)
}

#[cfg(windows)]
mod imp {
    use anyhow::Context as _;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    use windows::core::PCWSTR;
    use zeroize::{Zeroize as _, Zeroizing};

    /// An input blob borrowing `data`. DPAPI only reads input blobs.
    fn input(data: &[u8]) -> anyhow::Result<CRYPT_INTEGER_BLOB> {
        Ok(CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(data.len()).context("data too large to protect")?,
            pbData: data.as_ptr().cast_mut(),
        })
    }

    /// An output blob allocated by DPAPI with `LocalAlloc`; wiped and freed on drop.
    struct Output(CRYPT_INTEGER_BLOB);

    impl Output {
        fn as_slice(&self) -> &[u8] {
            if self.0.pbData.is_null() || self.0.cbData == 0 {
                return &[];
            }
            // SAFETY: on success DPAPI set `pbData` to a `LocalAlloc` buffer of exactly `cbData`
            // initialized bytes, owned by this value until `drop` frees it; non-null checked above.
            unsafe { std::slice::from_raw_parts(self.0.pbData, self.0.cbData as usize) }
        }
    }

    impl Drop for Output {
        fn drop(&mut self) {
            if self.0.pbData.is_null() {
                return;
            }
            // SAFETY: same buffer as in `as_slice`, exclusively owned here; wiping it before
            // freeing keeps a decrypted key out of freed heap memory.
            unsafe { std::slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize) }
                .zeroize();
            // SAFETY: `pbData` was allocated by DPAPI with `LocalAlloc` and is freed exactly once
            // (this is the only owner; `drop` runs once). The return value only reports failure,
            // and there is nothing useful to do about a failed free.
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0.pbData.cast()))) };
        }
    }

    pub fn protect(plain: &[u8]) -> anyhow::Result<Vec<u8>> {
        let input = input(plain)?;
        let mut out = Output(CRYPT_INTEGER_BLOB::default());
        // SAFETY: `input` points at `plain`, alive and unmodified for the whole call; no
        // description, entropy, reserved or prompt pointers (null / None); `out.0` is a valid,
        // writable blob that DPAPI fills with a `LocalAlloc` buffer, freed by `Output::drop`.
        unsafe {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out.0,
            )
        }
        .context("Windows could not protect the PC's key")?;
        Ok(out.as_slice().to_vec())
    }

    pub fn unprotect(blob: &[u8]) -> anyhow::Result<Zeroizing<Vec<u8>>> {
        let input = input(blob)?;
        let mut out = Output(CRYPT_INTEGER_BLOB::default());
        // SAFETY: as in `protect`; no description is requested (None), so DPAPI allocates
        // nothing else for us to free.
        unsafe {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out.0,
            )
        }
        .context(
            "Windows could not unlock the PC's key (made by another user or PC, or damaged)",
        )?;
        Ok(Zeroizing::new(out.as_slice().to_vec()))
    }
}

/// DPAPI exists only on Windows; the desktop app still builds elsewhere for CI.
#[cfg(not(windows))]
mod imp {
    use zeroize::Zeroizing;

    pub fn protect(_plain: &[u8]) -> anyhow::Result<Vec<u8>> {
        anyhow::bail!("protecting the PC's key needs Windows")
    }

    pub fn unprotect(_blob: &[u8]) -> anyhow::Result<Zeroizing<Vec<u8>>> {
        anyhow::bail!("unlocking the PC's key needs Windows")
    }
}
#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip() {
        let secret = b"not a real key, just bytes \x00\x01\x02".to_vec();
        let blob = protect(&secret).unwrap();
        assert_ne!(blob, secret);
        assert!(
            !blob.windows(secret.len()).any(|w| w == secret.as_slice()),
            "plain bytes visible in the blob"
        );
        assert_eq!(unprotect(&blob).unwrap().as_slice(), secret.as_slice());
    }

    #[test]
    fn empty_round_trip() {
        let blob = protect(&[]).unwrap();
        assert!(unprotect(&blob).unwrap().is_empty());
    }

    #[test]
    fn tampered_blob_is_refused() {
        let mut blob = protect(b"secret").unwrap();
        let last = blob.len() - 1;
        blob[last] ^= 0x55;
        assert!(unprotect(&blob).is_err());
        assert!(unprotect(b"garbage").is_err());
    }
}
