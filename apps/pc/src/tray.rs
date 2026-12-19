//! The tray icon: its colour follows the connection ([`TrayState`]) and its menu has "Abrir"
//! and "Salir" (desktop app spec §2.3). The labels come from the frontend's i18n files, read at
//! compile time, so the words live in one place. The logo's ink follows the taskbar: light on
//! a dark taskbar, dark on a light one ([`Taskbar`]).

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

/// The taskbar's colour, which the tray icon's ink must stand out from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taskbar {
    Dark,
    Light,
}

/// Windows' `SystemUsesLightTheme` value: 1 is a light taskbar; anything else, or none (an
/// older Windows), the dark one Windows ships with.
pub fn taskbar_from(system_uses_light_theme: Option<u32>) -> Taskbar {
    if system_uses_light_theme == Some(1) {
        Taskbar::Light
    } else {
        Taskbar::Dark
    }
}

/// The taskbar's colour now, read (never written) from the user's theme settings.
#[cfg(windows)]
pub fn taskbar() -> Taskbar {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let value = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
        .ok();
    taskbar_from(value)
}

/// Other systems have no such setting: the same rule with no value, the dark taskbar.
#[cfg(not(windows))]
pub fn taskbar() -> Taskbar {
    taskbar_from(None)
}

/// The logo's ink in the tray PNGs (the app's `--text`), made for the dark taskbar.
const LIGHT_INK: [u8; 3] = [0xE6, 0xEC, 0xF2];
/// The ink for a light taskbar (the app's `--bg`).
const DARK_INK: [u8; 3] = [0x1B, 0x25, 0x32];
/// How far (per channel) an edge pixel's colour may stray from the ink and still be ink.
const INK_TOLERANCE: u8 = 40;

/// The tray picture for a state on a taskbar: the logo in light ink on a dark taskbar and in
/// dark ink on a light one; the state dot keeps its colour.
pub fn icon(state: TrayState, taskbar: Taskbar) -> tauri::Result<Image<'static>> {
    let image = Image::from_bytes(match state {
        TrayState::Ok => ICON_OK,
        TrayState::Warn => ICON_WARN,
        TrayState::Bad => ICON_BAD,
    })?;
    Ok(match taskbar {
        Taskbar::Dark => image,
        Taskbar::Light => {
            let (width, height) = (image.width(), image.height());
            let mut rgba = image.rgba().to_vec();
            reink(&mut rgba, DARK_INK);
            Image::new_owned(rgba, width, height)
        }
    })
}

/// Paints the logo's ink pixels `ink`, keeping their alpha (the smooth edges) and every other
/// colour (the state dot).
fn reink(rgba: &mut [u8], ink: [u8; 3]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let is_ink = px
            .iter()
            .zip(LIGHT_INK)
            .all(|(&c, i)| c.abs_diff(i) <= INK_TOLERANCE);
        if is_ink {
            px[..3].copy_from_slice(&ink);
        }
    }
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
        .icon(icon(TrayState::Warn, taskbar())?)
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

    const STATES: [TrayState; 3] = [TrayState::Ok, TrayState::Warn, TrayState::Bad];
    /// Windows 11's taskbars, light and dark.
    const LIGHT_BAR: [u8; 3] = [0xF3, 0xF3, 0xF3];
    const DARK_BAR: [u8; 3] = [0x20, 0x20, 0x20];

    fn luminance(c: [u8; 3]) -> f64 {
        let lin = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
    }

    fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    fn dot_colour(state: TrayState) -> [u8; 3] {
        match state {
            TrayState::Ok => [0x34, 0xC9, 0x8B],
            TrayState::Warn => [0xF2, 0xC9, 0x4C],
            TrayState::Bad => [0xEB, 0x57, 0x57],
        }
    }

    fn near(a: [u8; 3], b: [u8; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 24)
    }

    /// The solid pixels of an icon: (colour, is the state dot).
    fn solid(state: TrayState, bar: Taskbar) -> Vec<([u8; 3], bool)> {
        let image = icon(state, bar).unwrap();
        image
            .rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] >= 200)
            .map(|p| {
                let c = [p[0], p[1], p[2]];
                (c, near(c, dot_colour(state)))
            })
            .collect()
    }

    #[test]
    fn tray_icons_decode() {
        for state in STATES {
            for bar in [Taskbar::Dark, Taskbar::Light] {
                let image = icon(state, bar).unwrap();
                assert_eq!((image.width(), image.height()), (32, 32));
            }
        }
    }

    /// Known defect: the light ink was barely visible on a light taskbar. The logo's ink must
    /// stand out (4.5:1) from the taskbar it is on.
    #[test]
    fn the_ink_stands_out_on_either_taskbar() {
        for state in STATES {
            for (bar, colour) in [(Taskbar::Dark, DARK_BAR), (Taskbar::Light, LIGHT_BAR)] {
                let ink: Vec<[u8; 3]> = solid(state, bar)
                    .into_iter()
                    .filter(|&(_, dot)| !dot)
                    .map(|(c, _)| c)
                    .collect();
                assert!(ink.len() > 100, "the logo is there ({state:?}, {bar:?})");
                for c in ink {
                    let ratio = contrast(c, colour);
                    assert!(ratio >= 4.5, "{c:?} on {bar:?}: {ratio:.2}");
                }
            }
        }
    }

    /// The state dot keeps its colour (green, amber, red) on both taskbars.
    #[test]
    fn the_state_dot_keeps_its_colour() {
        for state in STATES {
            let dark = solid(state, Taskbar::Dark).iter().filter(|p| p.1).count();
            let light = solid(state, Taskbar::Light).iter().filter(|p| p.1).count();
            assert!(dark > 100, "{state:?}");
            assert_eq!(dark, light, "{state:?}");
        }
    }

    #[test]
    fn taskbar_follows_the_system_theme_value() {
        assert_eq!(taskbar_from(Some(1)), Taskbar::Light);
        assert_eq!(taskbar_from(Some(0)), Taskbar::Dark);
        assert_eq!(taskbar_from(None), Taskbar::Dark);
    }
}
