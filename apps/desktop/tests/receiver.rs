//! The receiver as a library (desktop app plan, Task 2). No audio device is opened: every test
//! uses `OutputChoice::Null`, and each one its own scratch data folder (never the real
//! `%APPDATA%\PCphonic`).

#![allow(clippy::unwrap_used)]

use pcphonic_desktop::{Position, position_of};
use pcphonic_dsp::voice::ProfileId;

#[test]
fn snapshot_maps_profile_to_position() {
    assert_eq!(position_of(ProfileId::Ear), Position::Ear);
    assert_eq!(position_of(ProfileId::Hand), Position::Hand);
    assert_eq!(position_of(ProfileId::Table), Position::Table);
    assert_eq!(position_of(ProfileId::Far), Position::Far);
}

/// The PC's key is protected by Windows (DPAPI): elsewhere the receiver refuses to start rather
/// than keep the key unprotected.
#[cfg(not(windows))]
#[test]
fn start_needs_windows() {
    use std::sync::Arc;

    use pcphonic_desktop::{
        DataDir, Hint, OutputChoice, PairingView, ReceiverConfig, RunArgs, start,
    };

    struct NoView;
    impl PairingView for NoView {
        fn show(&self, _uri: &str) {}
        fn hide(&self) {}
        fn say(&self, _hint: Hint) {}
    }

    let dir = tempfile::tempdir().unwrap();
    let cfg = ReceiverConfig {
        data_dir: DataDir::at(dir.path().join("PCphonic")),
        run: RunArgs {
            port: 0,
            ..RunArgs::default()
        },
        pairing: false,
        output: OutputChoice::Null,
        console: false,
    };
    let Err(err) = start(cfg, Arc::new(NoView)) else {
        panic!("the receiver started without Windows");
    };
    assert!(format!("{err:#}").contains("needs Windows"), "{err:#}");
}

/// Starting the receiver needs Windows (the key, above).
#[cfg(windows)]
mod running {
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use pcphonic_desktop::{
        ALREADY_RUNNING, Connection, DataDir, Hint, OutputChoice, PairingView, ReceiverConfig,
        ReceiverHandle, RunArgs, netif, start,
    };
    use pcphonic_proto::{MAX_PAIRING_ADDRS, PAIRING_BASE};

    /// What a [`PairingView`] was told, in order.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Seen {
        Show(String),
        Hide,
        Say(Hint),
    }

    #[derive(Default)]
    struct RecordingView(Mutex<Vec<Seen>>);

    impl RecordingView {
        fn seen(&self) -> Vec<Seen> {
            self.0.lock().unwrap().clone()
        }
    }

    impl PairingView for RecordingView {
        fn show(&self, uri: &str) {
            self.0.lock().unwrap().push(Seen::Show(uri.to_owned()));
        }
        fn hide(&self) {
            self.0.lock().unwrap().push(Seen::Hide);
        }
        fn say(&self, hint: Hint) {
            self.0.lock().unwrap().push(Seen::Say(hint));
        }
    }

    fn config(dir: &tempfile::TempDir) -> ReceiverConfig {
        let run = RunArgs {
            // Discovery on any free port: tests run in parallel and must not fight over 47800.
            port: 0,
            ..RunArgs::default()
        };
        ReceiverConfig {
            data_dir: DataDir::at(dir.path().join("PCphonic")),
            run,
            pairing: false,
            output: OutputChoice::Null,
            console: false,
        }
    }

    /// Waits (at most 2 s) until the stats thread has written the snapshot a few times and the
    /// null output has pulled audio a few times: both threads really run.
    fn wait_running(handle: &ReceiverHandle) {
        let t0 = Instant::now();
        loop {
            let l = handle.liveness();
            if l.snapshot_updates >= 3 && l.output_callbacks >= 3 {
                return;
            }
            assert!(t0.elapsed() < Duration::from_secs(2), "not running: {l:?}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn start_and_shutdown_with_null_output() {
        let dir = tempfile::tempdir().unwrap();
        let handle = start(config(&dir), Arc::new(RecordingView::default())).unwrap();
        wait_running(&handle);
        let snap = handle.snapshot();
        assert_eq!(snap.connection, Connection::Searching);
        assert!(!snap.muted);
        assert_eq!(snap.position, None);
        assert_eq!(snap.bars, 0);
        // The handle records mute even before Task 3 wires the fade.
        handle.set_mute(true);
        assert!(handle.snapshot().muted);
        let t0 = Instant::now();
        handle.shutdown().unwrap();
        assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    }

    #[test]
    fn second_receiver_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let first = start(config(&dir), Arc::new(RecordingView::default())).unwrap();
        let Err(err) = start(config(&dir), Arc::new(RecordingView::default())) else {
            panic!("a second receiver on the same data folder started");
        };
        assert_eq!(err.to_string(), ALREADY_RUNNING);
        first.shutdown().unwrap();
        // Released: the next one starts.
        let again = start(config(&dir), Arc::new(RecordingView::default())).unwrap();
        again.shutdown().unwrap();
    }

    /// With no phone paired a pairing window opens at once and its code goes to the view. A PC
    /// with no home-network address (a CI runner) cannot draw a code: the view is told so
    /// instead, and nothing is shown or hidden.
    #[test]
    fn pairing_view_shows_qr_with_no_phones() {
        let dir = tempfile::tempdir().unwrap();
        let view = Arc::new(RecordingView::default());
        let handle = start(config(&dir), Arc::clone(&view) as Arc<dyn PairingView>).unwrap();
        let t0 = Instant::now();
        let first = loop {
            let first = view
                .seen()
                .into_iter()
                .find(|s| matches!(s, Seen::Show(_) | Seen::Say(Hint::NoNetwork)));
            if let Some(first) = first {
                break first;
            }
            assert!(
                t0.elapsed() < Duration::from_secs(10),
                "no code shown and no network said: {:?}",
                view.seen()
            );
            thread::sleep(Duration::from_millis(20));
        };
        // No phone is paired: nobody to forget.
        assert!(handle.phones().is_empty());
        handle.shutdown().unwrap();
        let seen = view.seen();
        if let Seen::Show(uri) = first {
            assert!(uri.starts_with(PAIRING_BASE), "not a pairing link");
            assert_eq!(seen.last(), Some(&Seen::Hide), "{seen:?}");
        } else {
            // Said only because this PC really has no address a phone could reach.
            assert!(
                netif::advertised_addrs(&netif::list(), MAX_PAIRING_ADDRS).is_empty(),
                "no network said on a PC with a home-network address"
            );
            assert!(
                !seen.iter().any(|s| matches!(s, Seen::Show(_) | Seen::Hide)),
                "{seen:?}"
            );
        }
    }

    #[test]
    fn snapshot_serializes_in_camel_case_with_lowercase_states() {
        let dir = tempfile::tempdir().unwrap();
        let handle = start(config(&dir), Arc::new(RecordingView::default())).unwrap();
        wait_running(&handle);
        let json = serde_json::to_value(handle.snapshot()).unwrap();
        assert_eq!(json["connection"], "searching");
        assert!(json.get("chosenByUser").is_some(), "{json}");
        assert!(json.get("voiceLevel").is_some(), "{json}");
        assert!(json["numbers"].get("lossPct").is_some(), "{json}");
        handle.shutdown().unwrap();
    }

    /// Tauri commands and app teardown run inside a tokio runtime: stopping the receiver there
    /// must not panic (`block_on` inside a runtime does).
    #[test]
    fn shutdown_and_drop_inside_a_tokio_runtime() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let handle = start(config(&dir), Arc::new(RecordingView::default())).unwrap();
        wait_running(&handle);
        rt.block_on(async move { drop(handle) });
        let handle = start(config(&dir), Arc::new(RecordingView::default())).unwrap();
        wait_running(&handle);
        rt.block_on(async move { handle.shutdown() }).unwrap();
    }
}
