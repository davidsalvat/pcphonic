//! One running `run`/`pair` per data folder (Review Focus 4): two would fight over the ports,
//! VB-CABLE and `phones.json`.
//!
//! The lock is the OS file lock on `run.lock` in the data folder, held for the life of the
//! process: Windows releases it when the process ends, even after a crash, so a stale file
//! never blocks the next start.

use std::fs::{File, TryLockError};

use anyhow::Context as _;

use crate::paths::DataDir;

/// What the user reads when another instance holds the lock.
pub const ALREADY_RUNNING: &str = "PCphonic is already running. Stop it first (Ctrl+C in its \
                                   window), then try again.";

/// Held while this process is the running PCphonic. Released on drop or exit.
#[derive(Debug)]
pub struct InstanceLock(#[expect(dead_code, reason = "held for its lock only")] File);

impl InstanceLock {
    /// Takes the lock, or fails with [`ALREADY_RUNNING`] if another process holds it.
    pub fn acquire(dir: &DataDir) -> anyhow::Result<Self> {
        dir.ensure()?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.run_lock())
            .context("cannot open run.lock in the PCphonic data folder")?;
        match file.try_lock() {
            Ok(()) => Ok(Self(file)),
            Err(TryLockError::WouldBlock) => anyhow::bail!(ALREADY_RUNNING),
            Err(TryLockError::Error(e)) => {
                Err(e).context("cannot lock run.lock in the PCphonic data folder")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_instance_lock_fails_with_already_running() {
        let t = tempfile::tempdir().unwrap();
        let dir = DataDir::at(t.path().join("PCphonic"));
        let first = InstanceLock::acquire(&dir).unwrap();
        let err = InstanceLock::acquire(&dir).expect_err("second instance refused");
        assert!(format!("{err:#}").contains("already running"), "{err:#}");
        drop(first);
        let again = InstanceLock::acquire(&dir);
        assert!(again.is_ok(), "released on drop");
    }
}
