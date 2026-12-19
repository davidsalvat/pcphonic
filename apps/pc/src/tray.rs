//! The tray icon: its colour follows the connection ([`TrayState`]) and its menu has "Abrir"
//! and "Salir" (desktop app spec §2.3). The labels come from the frontend's i18n files, read at
//! compile time, so the words live in one place.

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Runtime};

use crate::bridge::TrayState;

const ES: &str = include_str!("../../../ui/src/i18n/es.json");
const EN: &str = include_str!("../../../ui/src/i18n/en.json");

const ICON_OK: &[u8] = include_bytes!("../icons/tray-ok.png");
const ICON_WARN: &[u8] = include_bytes!("../icons/tray-warn.png");
const ICON_BAD: &[u8] = include_bytes!("../icons/tray-bad.png");

/// The tray's id, to find it again.
pub const TRAY_ID: &str = "main";
const OPEN: &str = "open";
const QUIT: &str = "quit";

/// The tray menu's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayLabels {
    pub open: String,
    pub quit: String,
}

/// English when the system's language starts with "en", Spanish otherwise (like the window).
pub fn labels(system_locale: Option<&str>) -> TrayLabels {
    let english = system_locale.is_some_and(|l| l.to_ascii_lowercase().starts_with("en"));
    let dict: serde_json::Value =
        serde_json::from_str(if english { EN } else { ES }).unwrap_or_default();
    let word = |key: &str| {
        dict["tray"][key]
            .as_str()
            .map_or_else(|| format!("tray.{key}"), str::to_owned)
    };
    TrayLabels {
        open: word(OPEN),
        quit: word(QUIT),
    }
}

/// The tray picture for a state.
pub fn icon(state: TrayState) -> tauri::Result<Image<'static>> {
    Image::from_bytes(match state {
        TrayState::Ok => ICON_OK,
        TrayState::Warn => ICON_WARN,
        TrayState::Bad => ICON_BAD,
    })
}

/// Builds the tray (amber until the first snapshot). `open` shows the window; `quit` ends the
/// app. A left click on the icon opens the window too.
pub fn build<R: Runtime>(
    app: &AppHandle<R>,
    words: &TrayLabels,
    open: impl Fn(&AppHandle<R>) + Send + Sync + Clone + 'static,
    quit: impl Fn(&AppHandle<R>) + Send + Sync + 'static,
) -> tauri::Result<TrayIcon<R>> {
    let open_item = MenuItem::with_id(app, OPEN, &words.open, true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, QUIT, &words.quit, true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_item, &quit_item])?;
    let open_on_click = open.clone();
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon(TrayState::Warn)?)
        .tooltip("PCphonic")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            OPEN => open(app),
            QUIT => quit(app),
            _ => {}
        })
        .on_tray_icon_event(move |tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                open_on_click(tray.app_handle());
            }
        })
        .build(app)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn tray_labels_come_from_the_i18n_files() {
        let es = labels(Some("es-ES"));
        assert_eq!(es.open, "Abrir");
        assert_eq!(es.quit, "Salir");
        let en = labels(Some("en-GB"));
        assert_eq!(en.open, "Open");
        assert_eq!(en.quit, "Quit");
        // Any other language, or none known: Spanish.
        assert_eq!(labels(Some("fr-FR")), es);
        assert_eq!(labels(None), es);
    }

    #[test]
    fn tray_icons_decode() {
        for state in [TrayState::Ok, TrayState::Warn, TrayState::Bad] {
            let image = icon(state).unwrap();
            assert_eq!((image.width(), image.height()), (32, 32));
        }
    }
}
