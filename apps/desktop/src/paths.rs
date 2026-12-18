//! Where the PC keeps its state: `%APPDATA%\PCphonic` (spec §3.4, §8.2).
//!
//! Paths are never printed or logged: they contain the Windows user name.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use anyhow::Context as _;

/// The folder holding the identity, the trusted phones and the pairing image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDir(PathBuf);

impl DataDir {
    /// `%APPDATA%\PCphonic` (the roaming config folder of the current user).
    pub fn default_dir() -> anyhow::Result<Self> {
        let base = directories::BaseDirs::new()
            .context("cannot find this user's application data folder")?;
        Ok(Self(base.config_dir().join("PCphonic")))
    }

    /// A specific folder (the hidden `--data-dir` flag, tests).
    pub fn at(path: PathBuf) -> Self {
        Self(path)
    }

    #[cfg(test)]
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Creates the folder if it does not exist yet.
    pub fn ensure(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.0).context("cannot create the PCphonic data folder")
    }

    /// The PC's private key, protected with DPAPI.
    pub fn identity_key(&self) -> PathBuf {
        self.0.join("identity.key")
    }

    /// The PC's certificate (public).
    pub fn identity_crt(&self) -> PathBuf {
        self.0.join("identity.crt")
    }

    /// The trusted phones.
    pub fn phones(&self) -> PathBuf {
        self.0.join("phones.json")
    }

    /// The pairing QR as an image, while a pairing window is open.
    pub fn pair_png(&self) -> PathBuf {
        self.0.join("pair.png")
    }

    /// Locked by the running `run`/`pair` process for its whole life (single instance).
    pub fn run_lock(&self) -> PathBuf {
        self.0.join("run.lock")
    }

    /// Locked for a moment by every writer of `phones.json` (`run`, `phones forget`, `reset`),
    /// so their read-modify-write cycles never interleave.
    pub fn phones_lock(&self) -> PathBuf {
        self.0.join("phones.lock")
    }
}

/// The file name alone, for messages: full paths contain the Windows user name.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// Reads a whole file of at most `max` bytes; a bigger one is `InvalidData`.
pub fn read_capped(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    std::fs::File::open(path)?
        .take(max + 1)
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("larger than {max} bytes"),
        ));
    }
    Ok(buf)
}

/// Replaces `path` atomically: writes `<name>.tmp` in the same folder, flushes it to disk and
/// renames it over `path`. A failed write leaves the old file as it was and no `.tmp` behind.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let name = file_name(path);
    let tmp = path.with_file_name(format!("{name}.tmp"));
    let result = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.with_context(|| format!("cannot write {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_live_in_the_data_dir() {
        let d = DataDir::at(PathBuf::from("x"));
        for (p, name) in [
            (d.identity_key(), "identity.key"),
            (d.identity_crt(), "identity.crt"),
            (d.phones(), "phones.json"),
            (d.pair_png(), "pair.png"),
            (d.run_lock(), "run.lock"),
            (d.phones_lock(), "phones.lock"),
        ] {
            assert_eq!(p, Path::new("x").join(name));
        }
    }

    #[test]
    fn default_dir_ends_in_pcphonic() {
        let d = DataDir::default_dir().unwrap();
        assert!(d.path().ends_with("PCphonic"));
    }
}
