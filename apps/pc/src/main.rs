//! PCphonic for Windows: the receiver, its window and its tray icon in one process (desktop app
//! spec §2, §6).
//!
//! The receiver starts first; then the tray and the window. Closing the window hides it to the
//! tray (the receiver keeps running, the phone stops sending its pose); "Salir" in the tray
//! stops everything. A second launch focuses the window that is already open.
//!
//! Development flags: `--data-dir <folder>` (instead of `%APPDATA%\PCphonic`) and the hidden
//! `--null-output` (no audio device at all). Without the latter the audio goes to VB-CABLE,
//! never to the speakers.

// No console window behind the app in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod tray;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::Context as _;
use pcphonic_desktop::{
    DataDir, OutputChoice, PhoneEntry, PhoneKey, PhoneShapeInfo, PoseReading, ReceiverConfig,
    RunArgs,
};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter as _, Manager as _, RunEvent, State, WebviewWindowBuilder, Wry};
use tracing::warn;

use crate::bridge::{Bridge, Emit, HintKey, StartError, TrayState, tray_state};

/// The window's label in `tauri.conf.json`.
const MAIN: &str = "main";
/// How often the window gets the snapshot (and the tray its colour).
const SNAPSHOT_EVERY: Duration = Duration::from_millis(100);
/// How often a new pose is looked for (the phone sends about 30 a second).
const POSE_EVERY: Duration = Duration::from_millis(33);

/// What the commands and the app's threads share.
struct App {
    bridge: Bridge,
    /// Where the pose goes (`subscribe_pose`); `None` until the window asks.
    pose: Mutex<Option<Channel<PoseReading>>>,
    /// A new pose subscription or a visibility change: send the next pose whatever its `seq`.
    pose_reset: AtomicBool,
    /// The app is quitting: the threads stop.
    quitting: AtomicBool,
}

/// Emits to the window through the app handle.
struct WindowEvents(AppHandle<Wry>);

impl Emit for WindowEvents {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        if self.0.emit(event, payload).is_err() {
            warn!("the window could not be told about a change");
        }
    }
}

/// The command line: development flags only.
struct Flags {
    data_dir: Option<PathBuf>,
    null_output: bool,
}

fn flags(mut args: impl Iterator<Item = String>) -> anyhow::Result<Flags> {
    let mut f = Flags {
        data_dir: None,
        null_output: false,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => {
                f.data_dir = Some(args.next().context("--data-dir needs a folder")?.into());
            }
            "--null-output" => f.null_output = true,
            _ => {}
        }
    }
    Ok(f)
}

#[tauri::command]
fn set_mute(app: State<'_, Arc<App>>, on: bool) {
    app.bridge.set_mute(on);
}

#[tauri::command]
fn set_position(app: State<'_, Arc<App>>, choice: String) -> Result<(), String> {
    app.bridge.set_position(&choice)
}

#[tauri::command]
fn set_denoise(app: State<'_, Arc<App>>, on: bool) {
    app.bridge.set_denoise(on);
}

#[tauri::command]
fn compare(app: State<'_, Arc<App>>, down: bool) {
    app.bridge.compare(down);
}

#[tauri::command]
fn open_pairing(app: State<'_, Arc<App>>) {
    app.bridge.open_pairing();
}

#[tauri::command]
fn forget_phone(app: State<'_, Arc<App>>, key: PhoneKey) {
    app.bridge.forget_phone(key);
}

#[tauri::command]
fn phones(app: State<'_, Arc<App>>) -> Vec<PhoneEntry> {
    app.bridge.phones()
}

#[tauri::command]
fn phone_shape(app: State<'_, Arc<App>>) -> Option<PhoneShapeInfo> {
    app.bridge.phone_shape()
}

#[tauri::command]
fn pairing_uri(app: State<'_, Arc<App>>) -> Option<String> {
    app.bridge.pairing_uri()
}

#[tauri::command]
fn hint(app: State<'_, Arc<App>>) -> Option<HintKey> {
    app.bridge.hint()
}

#[tauri::command]
fn start_error(app: State<'_, Arc<App>>) -> Option<StartError> {
    app.bridge.start_error()
}

#[tauri::command]
fn subscribe_pose(app: State<'_, Arc<App>>, channel: Channel<PoseReading>) {
    match app.pose.lock() {
        Ok(mut p) => *p = Some(channel),
        Err(poisoned) => *poisoned.into_inner() = Some(channel),
    }
    app.pose_reset.store(true, Ordering::Relaxed);
}

/// Reads the window's visibility and tells the receiver whether the pose is wanted.
fn window_seen(handle: &AppHandle<Wry>) {
    let Some(w) = handle.get_webview_window(MAIN) else {
        return;
    };
    let visible = w.is_visible().unwrap_or(false);
    let minimized = w.is_minimized().unwrap_or(false);
    let app = handle.state::<Arc<App>>();
    let before = app.bridge.pose_is_wanted();
    if app.bridge.window_seen(visible, minimized, visible) != before {
        app.pose_reset.store(true, Ordering::Relaxed);
    }
}

/// Shows the window (from the tray or a second launch) and gives it the focus.
fn open_window(handle: &AppHandle<Wry>) {
    if let Some(w) = handle.get_webview_window(MAIN) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
    window_seen(handle);
}

/// 10 times a second: the snapshot to the window, the colour to the tray.
fn snapshot_loop(handle: AppHandle<Wry>, app: Arc<App>) {
    let mut shown: Option<TrayState> = None;
    while !app.quitting.load(Ordering::Relaxed) {
        let snap = app.bridge.snapshot();
        // No receiver (it could not start): red until the user fixes it and reopens the app.
        let state = snap.as_ref().map_or(TrayState::Bad, tray_state);
        if shown != Some(state)
            && let Some(tray) = handle.tray_by_id(tray::TRAY_ID)
            && let Ok(icon) = tray::icon(state)
            && tray.set_icon(Some(icon)).is_ok()
        {
            shown = Some(state);
        }
        if let Some(snap) = snap {
            let _ = handle.emit("snapshot", snap);
        }
        thread::sleep(SNAPSHOT_EVERY);
    }
}

/// About 30 times a second: the latest pose to the window, only when it is new and wanted.
fn pose_loop(app: Arc<App>) {
    let mut last_seq: Option<u16> = None;
    while !app.quitting.load(Ordering::Relaxed) {
        thread::sleep(POSE_EVERY);
        if app.pose_reset.swap(false, Ordering::Relaxed) {
            last_seq = None;
        }
        if !app.bridge.pose_is_wanted() {
            continue;
        }
        let Some(pose) = app.bridge.latest_pose() else {
            continue;
        };
        if last_seq == Some(pose.seq) {
            continue;
        }
        let channel = match app.pose.lock() {
            Ok(p) => p.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        if let Some(channel) = channel
            && channel.send(pose).is_ok()
        {
            last_seq = Some(pose.seq);
        }
    }
}

fn run() -> anyhow::Result<()> {
    let flags = flags(std::env::args().skip(1))?;
    let data_dir = match flags.data_dir {
        Some(path) => DataDir::at(path),
        None => DataDir::default_dir()?,
    };
    let cfg = ReceiverConfig {
        data_dir,
        run: RunArgs::default(),
        pairing: false,
        output: if flags.null_output {
            OutputChoice::Null
        } else {
            OutputChoice::Cable
        },
        console: false,
    };
    let words = tray::labels(sys_locale::get_locale().as_deref());
    let cfg = Mutex::new(Some(cfg));

    let app = tauri::Builder::default()
        // First: a second launch must be caught before anything else starts.
        .plugin(tauri_plugin_single_instance::init(|handle, _args, _cwd| {
            open_window(handle);
        }))
        .setup(move |tauri_app| {
            let handle = tauri_app.handle().clone();
            let cfg = cfg
                .lock()
                .ok()
                .and_then(|mut c| c.take())
                .context("the app was set up twice")?;
            // The receiver starts before the window. If it cannot, the window opens anyway and
            // explains why (`start_error`); the app never exits silently.
            let bridge = Bridge::start(cfg, Arc::new(WindowEvents(handle.clone())));
            let app = Arc::new(App {
                bridge,
                pose: Mutex::new(None),
                pose_reset: AtomicBool::new(false),
                quitting: AtomicBool::new(false),
            });
            tauri_app.manage(Arc::clone(&app));
            tray::build(&handle, &words, open_window, |h| h.exit(0))?;
            let config = tauri_app
                .config()
                .app
                .windows
                .iter()
                .find(|w| w.label == MAIN)
                .context("tauri.conf.json has no main window")?
                .clone();
            WebviewWindowBuilder::from_config(&handle, &config)?.build()?;
            window_seen(&handle);
            if let Some(e) = app.bridge.start_error() {
                let _ = handle.emit("startError", e);
            }
            {
                let (handle, app) = (handle.clone(), Arc::clone(&app));
                thread::Builder::new()
                    .name("pcphonic-ui-snapshot".into())
                    .spawn(move || snapshot_loop(handle, app))?;
            }
            thread::Builder::new()
                .name("pcphonic-ui-pose".into())
                .spawn(move || pose_loop(app))?;
            Ok(())
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                // Closing hides to the tray: the receiver keeps running.
                api.prevent_close();
                let _ = window.hide();
                window_seen(window.app_handle());
            }
            tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Focused(_) => {
                window_seen(window.app_handle());
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            set_mute,
            set_position,
            set_denoise,
            compare,
            open_pairing,
            forget_phone,
            phones,
            phone_shape,
            pairing_uri,
            subscribe_pose,
            start_error,
            hint,
        ])
        .build(tauri::generate_context!())
        .context("the window could not be opened")?;

    app.run(|handle, event| {
        if let RunEvent::Exit = event
            && let Some(app) = handle.try_state::<Arc<App>>()
        {
            app.quitting.store(true, Ordering::Relaxed);
            if let Err(e) = app.bridge.shutdown() {
                warn!("{e:#}");
            }
        }
    });
    Ok(())
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();
    if let Err(e) = run() {
        tracing::error!("{e:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn args(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn development_flags() {
        let f = flags(args(&["--data-dir", "target/scratch-app", "--null-output"])).unwrap();
        assert_eq!(f.data_dir, Some(PathBuf::from("target/scratch-app")));
        assert!(f.null_output);
        let f = flags(args(&[])).unwrap();
        assert_eq!(f.data_dir, None);
        assert!(!f.null_output);
        assert!(flags(args(&["--data-dir"])).is_err());
    }
}
