//! What the window and the tray need from the receiver, without Tauri (desktop app spec §6).
//!
//! [`Bridge`] owns the running receiver; the Tauri commands in `main.rs` are one line each over
//! it. [`AppView`] is the receiver's [`PairingView`] for the window: it keeps the pairing link
//! for [`Bridge::pairing_uri`] and tells the frontend through an [`Emit`] (events `pairing` and
//! `hint`). The pure rules ([`tray_state`], [`pose_wanted`], [`parse_position`]) are tested here.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use pcphonic_desktop::{
    Connection, Hint, PairingView, PhoneEntry, PhoneKey, PhoneShapeInfo, PoseReading, Position,
    PositionChoice, ReceiverConfig, ReceiverHandle, UiSnapshot,
};
use serde_json::json;

/// Sends an event to the window (an `AppHandle` in the app, a recorder in tests). Must return
/// quickly: the receiver's control thread calls it.
pub trait Emit: Send + Sync + 'static {
    fn emit(&self, event: &str, payload: serde_json::Value);
}

/// The tray icon's colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    /// Green: a phone streams.
    Ok,
    /// Amber: searching for the phone, or its audio comes and goes.
    Warn,
    /// Red: nothing plays any more.
    Bad,
}

/// The tray colour for what the window shows.
pub fn tray_state(s: &UiSnapshot) -> TrayState {
    match s.connection {
        Connection::Connected => TrayState::Ok,
        Connection::Searching | Connection::Unstable => TrayState::Warn,
        Connection::Problem => TrayState::Bad,
    }
}

/// Whether the phone should stream its pose: only while the window can be seen (spec §2.4).
/// `focused_or_shown`: the window has the focus or was just shown (an unfocused window that is
/// on screen still counts as shown).
pub fn pose_wanted(visible: bool, minimized: bool, focused_or_shown: bool) -> bool {
    visible && !minimized && focused_or_shown
}

/// The frontend's position choice: `"auto"` or one of the five positions (lowercase).
pub fn parse_position(choice: &str) -> Option<PositionChoice> {
    let fixed = match choice {
        "auto" => return Some(PositionChoice::Auto),
        "ear" => Position::Ear,
        "hand" => Position::Hand,
        "table" => Position::Table,
        "pocket" => Position::Pocket,
        "far" => Position::Far,
        _ => return None,
    };
    Some(PositionChoice::Fixed(fixed))
}

/// The i18n key of a hint (`ui/src/i18n/*.json`).
pub fn hint_key(hint: Hint) -> &'static str {
    match hint {
        Hint::NoNetwork => "hint.noNetwork",
        Hint::FirewallMaybe => "hint.firewallMaybe",
        Hint::NoPhoneYet => "hint.noPhoneYet",
    }
}

/// The receiver's pairing view for the window.
pub struct AppView {
    /// The pairing link on screen (a single-use secret: never logged).
    uri: Mutex<Option<String>>,
    out: Arc<dyn Emit>,
}

impl AppView {
    pub fn new(out: Arc<dyn Emit>) -> Self {
        Self {
            uri: Mutex::new(None),
            out,
        }
    }

    /// The pairing link to draw as a QR, `None` while no pairing window is open.
    pub fn uri(&self) -> Option<String> {
        match self.uri.lock() {
            Ok(u) => u.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn set(&self, uri: Option<&str>) {
        match self.uri.lock() {
            Ok(mut u) => *u = uri.map(str::to_owned),
            Err(poisoned) => *poisoned.into_inner() = uri.map(str::to_owned),
        }
        self.out.emit("pairing", json!({ "uri": uri }));
    }
}

impl PairingView for AppView {
    fn show(&self, uri: &str) {
        self.set(Some(uri));
    }

    fn hide(&self) {
        self.set(None);
    }

    fn say(&self, hint: Hint) {
        self.out.emit("hint", json!(hint_key(hint)));
    }
}

/// The running receiver and what the window asked of it.
pub struct Bridge {
    /// `None` once the app has stopped it.
    handle: RwLock<Option<ReceiverHandle>>,
    view: Arc<AppView>,
    /// The pose is wanted now (the window can be seen).
    wanted: AtomicBool,
}

impl Bridge {
    /// Starts the receiver; its pairing code and hints go to `out`.
    pub fn start(cfg: ReceiverConfig, out: Arc<dyn Emit>) -> anyhow::Result<Self> {
        let view = Arc::new(AppView::new(out));
        let handle = pcphonic_desktop::start(cfg, Arc::clone(&view) as Arc<dyn PairingView>)?;
        Ok(Self {
            handle: RwLock::new(Some(handle)),
            view,
            wanted: AtomicBool::new(false),
        })
    }

    /// Runs `f` on the receiver; `None` once it is stopped.
    fn with<T>(&self, f: impl FnOnce(&ReceiverHandle) -> T) -> Option<T> {
        let guard = match self.handle.read() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.as_ref().map(f)
    }

    pub fn snapshot(&self) -> Option<UiSnapshot> {
        self.with(ReceiverHandle::snapshot)
    }

    pub fn set_mute(&self, on: bool) {
        self.with(|h| h.set_mute(on));
    }

    /// `Err` for a choice the frontend should never send.
    pub fn set_position(&self, choice: &str) -> Result<(), String> {
        let choice = parse_position(choice).ok_or_else(|| "unknown position".to_owned())?;
        self.with(|h| h.set_position(choice));
        Ok(())
    }

    pub fn set_denoise(&self, on: bool) {
        self.with(|h| h.set_denoise(on));
    }

    pub fn compare(&self, down: bool) {
        self.with(|h| h.compare(down));
    }

    pub fn open_pairing(&self) {
        self.with(ReceiverHandle::open_pairing);
    }

    pub fn forget_phone(&self, key: PhoneKey) {
        self.with(|h| h.forget_phone(key));
    }

    pub fn phones(&self) -> Vec<PhoneEntry> {
        self.with(ReceiverHandle::phones).unwrap_or_default()
    }

    pub fn phone_shape(&self) -> Option<PhoneShapeInfo> {
        self.with(ReceiverHandle::phone_shape).flatten()
    }

    pub fn pairing_uri(&self) -> Option<String> {
        self.view.uri()
    }

    pub fn latest_pose(&self) -> Option<PoseReading> {
        self.with(ReceiverHandle::latest_pose).flatten()
    }

    /// Whether the pose is wanted now.
    pub fn pose_is_wanted(&self) -> bool {
        self.wanted.load(Ordering::Relaxed)
    }

    /// The window's visibility changed: tells the phone to stream its pose or to stop. Returns
    /// the new value.
    pub fn window_seen(&self, visible: bool, minimized: bool, focused_or_shown: bool) -> bool {
        let on = pose_wanted(visible, minimized, focused_or_shown);
        if self.wanted.swap(on, Ordering::Relaxed) != on {
            self.with(|h| h.set_pose_wanted(on));
        }
        on
    }

    /// Stops the receiver and waits for it (safe from any thread). Later calls do nothing.
    pub fn shutdown(&self) -> anyhow::Result<()> {
        let handle = match self.handle.write() {
            Ok(mut g) => g.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        handle.map_or(Ok(()), ReceiverHandle::shutdown)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::thread;
    use std::time::{Duration, Instant};

    use pcphonic_desktop::{DataDir, OutputChoice, RunArgs};
    use pcphonic_proto::PAIRING_BASE;

    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<(String, serde_json::Value)>>);

    impl Emit for Recorder {
        fn emit(&self, event: &str, payload: serde_json::Value) {
            self.0.lock().unwrap().push((event.to_owned(), payload));
        }
    }

    fn snap(connection: Connection) -> UiSnapshot {
        UiSnapshot {
            connection,
            ..UiSnapshot::default()
        }
    }

    #[test]
    fn tray_state_mapping() {
        assert_eq!(tray_state(&snap(Connection::Connected)), TrayState::Ok);
        assert_eq!(tray_state(&snap(Connection::Searching)), TrayState::Warn);
        assert_eq!(tray_state(&snap(Connection::Unstable)), TrayState::Warn);
        assert_eq!(tray_state(&snap(Connection::Problem)), TrayState::Bad);
    }

    #[test]
    fn visibility_drives_pose_wanted() {
        // Hidden (closed to the tray).
        assert!(!pose_wanted(false, false, false));
        assert!(!pose_wanted(false, false, true));
        // Minimised.
        assert!(!pose_wanted(true, true, false));
        assert!(!pose_wanted(true, true, true));
        // Shown.
        assert!(pose_wanted(true, false, true));
    }

    #[test]
    fn position_choices_from_the_frontend() {
        assert_eq!(parse_position("auto"), Some(PositionChoice::Auto));
        assert_eq!(
            parse_position("ear"),
            Some(PositionChoice::Fixed(Position::Ear))
        );
        assert_eq!(
            parse_position("pocket"),
            Some(PositionChoice::Fixed(Position::Pocket))
        );
        assert_eq!(parse_position("Ear"), None);
        assert_eq!(parse_position(""), None);
    }

    #[test]
    fn view_keeps_the_link_and_tells_the_window() {
        let rec = Arc::new(Recorder::default());
        let view = AppView::new(Arc::clone(&rec) as Arc<dyn Emit>);
        view.show("https://pcphonic.app/p#abc");
        assert_eq!(view.uri().as_deref(), Some("https://pcphonic.app/p#abc"));
        view.say(Hint::FirewallMaybe);
        view.hide();
        assert_eq!(view.uri(), None);
        let seen = rec.0.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                (
                    "pairing".to_owned(),
                    json!({ "uri": "https://pcphonic.app/p#abc" })
                ),
                ("hint".to_owned(), json!("hint.firewallMaybe")),
                ("pairing".to_owned(), json!({ "uri": null })),
            ]
        );
    }

    #[test]
    fn opens_with_no_paired_phone() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ReceiverConfig {
            data_dir: DataDir::at(dir.path().join("PCphonic")),
            // Discovery on any free port: other tests run receivers at the same time.
            run: RunArgs {
                port: 0,
                ..RunArgs::default()
            },
            pairing: false,
            output: OutputChoice::Null,
            console: false,
        };
        let rec = Arc::new(Recorder::default());
        let bridge = Bridge::start(cfg, Arc::clone(&rec) as Arc<dyn Emit>).unwrap();
        let t0 = Instant::now();
        let uri = loop {
            if let Some(uri) = bridge.pairing_uri() {
                break uri;
            }
            assert!(
                t0.elapsed() < Duration::from_secs(10),
                "no pairing code: {:?}",
                rec.0.lock().unwrap()
            );
            thread::sleep(Duration::from_millis(20));
        };
        assert!(uri.starts_with(PAIRING_BASE), "not a pairing link");
        assert!(bridge.phones().is_empty());
        assert_eq!(
            bridge.snapshot().map(|s| s.connection),
            Some(Connection::Searching)
        );
        bridge.shutdown().unwrap();
        assert_eq!(bridge.pairing_uri(), None, "the code stays after stopping");
        assert_eq!(bridge.snapshot(), None);
        bridge.shutdown().unwrap();
    }
}
