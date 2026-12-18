//! The pairing QR on the PC (spec §3, §8.1): drawn in the terminal and written as
//! `pair.png` for when the terminal is too small or the phone cannot read it there.
//!
//! The QR carries a single-use token, so `pair.png` is removed when its window ends and on
//! the next start ([`remove_stale_png`]).

use std::path::Path;

use anyhow::Context as _;
use qrcode::render::unicode::Dense1x2;
use qrcode::{EcLevel, QrCode};
use tracing::warn;

use crate::paths::{DataDir, write_atomic};

/// PNG pixels per QR module: comfortable to scan from a screen.
const PNG_PX_PER_MODULE: u32 = 8;

fn code(uri: &str) -> anyhow::Result<QrCode> {
    QrCode::with_error_correction_level(uri, EcLevel::M).context("cannot draw the pairing code")
}

/// The QR drawn with half blocks, two module rows per text line, with its 4-module quiet zone.
///
/// Colours are inverted for the usual light-on-dark console: light modules and the quiet zone
/// are drawn as blocks, dark modules are left as the dark background.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "shown by `pair`, wired in task 5b")
)]
pub fn terminal(uri: &str) -> anyhow::Result<String> {
    Ok(code(uri)?
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .quiet_zone(true)
        .build())
}

/// Writes the QR as a PNG (dark on white): 8 px per module, 4-module quiet zone. Atomic, so
/// an image viewer never shows half a code.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "written by `pair`, wired in task 5b")
)]
pub fn write_png(uri: &str, path: &Path) -> anyhow::Result<()> {
    let img = code(uri)?
        .render::<image::Luma<u8>>()
        .module_dimensions(PNG_PX_PER_MODULE, PNG_PX_PER_MODULE)
        .quiet_zone(true)
        .build();
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .context("cannot encode the pairing image")?;
    write_atomic(path, &png)
}

/// Removes a `pair.png` left by an earlier window: its token is no longer valid. Failures are
/// only logged (without the path): a stale image is harmless once its window is closed.
pub fn remove_stale_png(dir: &DataDir) {
    match std::fs::remove_file(dir.pair_png()) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => warn!("could not delete an old pair.png: {}", e.kind()),
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use pcphonic_proto::{Majors, PairingInfo};
    use qrcode::{EcLevel, QrCode, Version};

    use super::*;

    fn uri(addrs: &[&str]) -> String {
        PairingInfo {
            cert_fingerprint: [0xab; 32],
            token: [0x07; 16],
            port: 47801,
            addrs: addrs.iter().map(|a| a.parse::<IpAddr>().unwrap()).collect(),
            majors: Majors::new(&[2]),
        }
        .to_uri()
        .unwrap()
    }

    /// URIs a PC can show: one IPv4 address, IPv4 + IPv6, and the longest (three IPv6).
    fn uris() -> [String; 3] {
        [
            uri(&["192.168.1.20"]),
            uri(&["192.168.1.20", "fd00::1"]),
            uri(&[
                "fd12:3456:789a:1:1111:2222:3333:4444",
                "fd12:3456:789a:2:1111:2222:3333:4444",
                "fd12:3456:789a:3:1111:2222:3333:4444",
            ]),
        ]
    }

    /// Module count of the QR for `uri`, checking it stays small enough to scan from a screen.
    fn modules(uri: &str) -> usize {
        let code = QrCode::with_error_correction_level(uri, EcLevel::M).unwrap();
        assert_eq!(code.error_correction_level(), EcLevel::M);
        let Version::Normal(v) = code.version() else {
            panic!("micro QR")
        };
        assert!(v <= 9, "QR version {v} for {} chars", uri.len());
        code.width()
    }

    #[test]
    fn qr_terminal_uses_half_blocks() {
        for u in uris() {
            let w = modules(&u);
            let art = terminal(&u).unwrap();
            println!("{} chars: {w} modules\n{art}", u.len());
            assert!(art.contains('▀') || art.contains('▄'), "{art}");
            // Quiet zone of 4 modules on each side, two module rows per line.
            let lines = art.lines().count();
            assert_eq!(lines, (w + 8).div_ceil(2), "{} chars", u.len());
            for line in art.lines() {
                assert_eq!(line.chars().count(), w + 8);
            }
        }
    }

    #[test]
    fn qr_png_is_at_least_8px_per_module() {
        let t = tempfile::tempdir().unwrap();
        for u in uris() {
            let w = modules(&u);
            let path = t.path().join("pair.png");
            write_png(&u, &path).unwrap();
            let img = image::open(&path).unwrap();
            assert!(img.width() as usize >= (w + 8) * 8, "{}", img.width());
            assert_eq!(img.width(), img.height());
        }
        let names: Vec<_> = std::fs::read_dir(t.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["pair.png"], "temporary files left behind");
    }

    #[test]
    fn stale_png_removed() {
        let t = tempfile::tempdir().unwrap();
        let d = DataDir::at(t.path().to_path_buf());
        remove_stale_png(&d);
        write_png(&uris()[0], &d.pair_png()).unwrap();
        assert!(d.pair_png().exists());
        remove_stale_png(&d);
        assert!(!d.pair_png().exists());
    }
}
