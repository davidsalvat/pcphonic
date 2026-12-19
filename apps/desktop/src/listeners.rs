//! "Is anyone listening?" without a driver (own-driver plan, stage 1, Task 1.3).
//!
//! Counts the audio sessions on VB-CABLE's endpoints through `IAudioSessionManager2`: apps
//! reading "CABLE Output" (Discord, our own `measure` recorder) and apps writing "CABLE Input"
//! (our `run`, anything else that would mix into the cable). Only counts are kept and logged,
//! never process names or ids (`CLAUDE.md` logging rule). A session is "active" while at least
//! one of its streams runs.
//!
//! The counting is safe code with unit tests; the Win32 part is the only `unsafe` here (COM
//! calls on interfaces this module owns).

#![allow(unsafe_code)]
// Without Windows only the stubs are used: the counting helpers stay for their tests.
#![cfg_attr(not(windows), allow(dead_code, unused_imports))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tracing::{info, warn};

/// One audio session as this module sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionInfo {
    /// At least one stream of the session is running.
    pub active: bool,
    /// The session belongs to this process.
    pub own: bool,
    /// The Windows system-sounds session.
    pub system: bool,
}

/// Sessions on one endpoint, counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct Clients {
    /// Active sessions of other apps.
    pub others_active: u32,
    /// Active sessions of this process.
    pub own_active: u32,
    /// Sessions that exist but run no stream (system sounds excluded).
    pub inactive: u32,
}

/// Counts `sessions`. The system-sounds session counts only when it is active (a Windows sound
/// really playing into the cable).
pub fn count(sessions: impl IntoIterator<Item = SessionInfo>) -> Clients {
    let mut c = Clients::default();
    for s in sessions {
        match (s.active, s.own) {
            (true, true) => c.own_active += 1,
            (true, false) => c.others_active += 1,
            (false, _) if !s.system => c.inactive += 1,
            (false, _) => {}
        }
    }
    c
}

/// What changed for other apps between two counts, if anything worth a log line.
pub fn change(before: Clients, now: Clients) -> Option<&'static str> {
    match (before.others_active, now.others_active) {
        (0, n) if n > 0 => Some("started"),
        (b, 0) if b > 0 => Some("stopped"),
        (b, n) if b != n => Some("changed"),
        _ => None,
    }
}

/// Which side of VB-CABLE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// "CABLE Output": apps reading what we play (Discord).
    Readers,
    /// "CABLE Input": apps writing into the cable.
    Writers,
}

impl Side {
    fn label(self) -> &'static str {
        match self {
            Self::Readers => "apps reading \"CABLE Output\"",
            Self::Writers => "apps writing into \"CABLE Input\"",
        }
    }
}

/// The current count on one side. Errors (no VB-CABLE, COM refused) are returned as is.
#[cfg(windows)]
pub fn snapshot(side: Side) -> anyhow::Result<Clients> {
    imp::Endpoint::open(side)?.count()
}

/// No audio sessions to count without Windows.
#[cfg(not(windows))]
pub fn snapshot(side: Side) -> anyhow::Result<Clients> {
    anyhow::bail!("cannot count the {} without Windows", side.label())
}

/// Logs, once a second, when other apps start or stop reading "CABLE Output" (counts only).
/// Stops and joins its thread on drop.
pub struct Watcher {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    #[cfg(windows)]
    pub fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("pcphonic-listeners".to_owned())
            .spawn(move || watch(&flag))
            .map_err(|e| warn!("listener watch not started ({e})"))
            .ok();
        Self { stop, thread }
    }

    /// Nothing to watch without Windows.
    #[cfg(not(windows))]
    pub fn start() -> Self {
        Self {
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(windows)]
fn watch(stop: &AtomicBool) {
    let ep = match imp::Endpoint::open(Side::Readers) {
        Ok(e) => e,
        Err(e) => {
            warn!("cannot watch {} ({e:#})", Side::Readers.label());
            return;
        }
    };
    let mut before = Clients::default();
    let mut first = true;
    while !stop.load(Ordering::Relaxed) {
        if let Ok(now) = ep.count() {
            if first {
                info!(
                    others = now.others_active,
                    "{} when the session started",
                    Side::Readers.label()
                );
                first = false;
            } else if let Some(what) = change(before, now) {
                info!(
                    before = before.others_active,
                    now = now.others_active,
                    "{}: {what}",
                    Side::Readers.label()
                );
            }
            before = now;
        }
        thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(windows)]
mod imp {
    use anyhow::Context as _;
    use windows::Win32::Media::Audio::{
        AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, eCapture, eRender,
    };
    use windows::Win32::System::Com::CLSCTX_ALL;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::core::Interface as _;

    use super::{Clients, SessionInfo, Side, count};
    use crate::wasapi_lowlat;

    /// The session manager of one VB-CABLE endpoint.
    pub struct Endpoint {
        manager: IAudioSessionManager2,
    }

    impl Endpoint {
        pub fn open(side: Side) -> anyhow::Result<Self> {
            let flow = match side {
                Side::Readers => eCapture,
                Side::Writers => eRender,
            };
            let (dev, _) = wasapi_lowlat::cable_endpoint(flow)?;
            // SAFETY: COM activation on a device interface owned here.
            let manager = unsafe { dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) }
                .context("cannot read the audio sessions")?;
            Ok(Self { manager })
        }

        pub fn count(&self) -> anyhow::Result<Clients> {
            // SAFETY: COM calls on interfaces owned here.
            unsafe {
                let me = GetCurrentProcessId();
                let list = self.manager.GetSessionEnumerator()?;
                let mut sessions = Vec::new();
                for i in 0..list.GetCount()? {
                    let s = list.GetSession(i)?;
                    let active = s.GetState()? == AudioSessionStateActive;
                    let s2: Option<IAudioSessionControl2> = s.cast().ok();
                    let own = s2
                        .as_ref()
                        .and_then(|c| c.GetProcessId().ok())
                        .is_some_and(|pid| pid == me);
                    // S_OK (0) means "this is the system-sounds session".
                    let system = s2.is_some_and(|c| c.IsSystemSoundsSession().0 == 0);
                    sessions.push(SessionInfo {
                        active,
                        own,
                        system,
                    });
                }
                Ok(count(sessions))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(active: bool, own: bool, system: bool) -> SessionInfo {
        SessionInfo {
            active,
            own,
            system,
        }
    }

    #[test]
    fn count_splits_own_others_and_idle() {
        let c = count([
            s(true, false, false),
            s(true, false, false),
            s(true, true, false),
            s(false, false, false),
            s(false, false, true),
        ]);
        assert_eq!(
            c,
            Clients {
                others_active: 2,
                own_active: 1,
                inactive: 1,
            }
        );
        assert_eq!(count([]), Clients::default());
    }

    #[test]
    fn active_system_sounds_count_as_another_app() {
        assert_eq!(count([s(true, false, true)]).others_active, 1);
    }

    #[test]
    fn change_reports_start_stop_and_count_changes_only() {
        let c = |n| Clients {
            others_active: n,
            ..Clients::default()
        };
        assert_eq!(change(c(0), c(1)), Some("started"));
        assert_eq!(change(c(2), c(0)), Some("stopped"));
        assert_eq!(change(c(1), c(2)), Some("changed"));
        assert_eq!(change(c(1), c(1)), None);
        // Our own sessions never produce a line.
        let own = Clients {
            own_active: 1,
            ..Clients::default()
        };
        assert_eq!(change(Clients::default(), own), None);
    }
}
