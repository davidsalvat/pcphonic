//! The shared game window: is it in front, and where.

/// A window's client area in virtual-desktop pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientRect {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

impl ClientRect {
    /// Width or height 0 (for example a minimized window).
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// Where the shared window is right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetWindow {
    NotInFront,
    InFront {
        client: ClientRect,
        cursor_inside: bool,
    },
}

/// Answers whether the shared process's window is the foreground window right now, where its
/// client area is and whether the cursor is inside it. Called once per event and per tick; the
/// implementation must not allocate, block or log.
pub trait Foreground {
    fn query(&mut self) -> TargetWindow;
}

/// Maps an absolute position (`0..=65535` per axis) to a pixel inside a non-empty client area:
/// `0` is the first pixel, `65535` the last.
pub fn map_abs(abs_x: u16, abs_y: u16, client: ClientRect) -> (i32, i32) {
    (
        client.left + scale(abs_x, client.width),
        client.top + scale(abs_y, client.height),
    )
}

fn scale(v: u16, size: u32) -> i32 {
    let span = u64::from(size.saturating_sub(1));
    ((u64::from(v) * span + 32_767) / 65_535) as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const RECT: ClientRect = ClientRect {
        left: 100,
        top: 50,
        width: 1920,
        height: 1080,
    };

    #[test]
    fn map_abs_exact_points() {
        assert_eq!(map_abs(0, 0, RECT), (100, 50));
        assert_eq!(map_abs(65535, 65535, RECT), (2019, 1129));
        assert_eq!(map_abs(32768, 32768, RECT), (1060, 590));
    }

    #[test]
    fn map_abs_negative_origin_and_one_pixel() {
        let r = ClientRect {
            left: -1920,
            top: -200,
            width: 1920,
            height: 1080,
        };
        assert_eq!(map_abs(0, 0, r), (-1920, -200));
        assert_eq!(map_abs(65535, 65535, r), (-1, 879));
        let one = ClientRect {
            left: 5,
            top: 6,
            width: 1,
            height: 1,
        };
        assert_eq!(map_abs(65535, 0, one), (5, 6));
    }

    #[test]
    fn empty_rect() {
        assert!(ClientRect { width: 0, ..RECT }.is_empty());
        assert!(ClientRect { height: 0, ..RECT }.is_empty());
        assert!(!RECT.is_empty());
    }

    proptest! {
        #[test]
        fn map_abs_stays_inside(
            ax in any::<u16>(),
            ay in any::<u16>(),
            left in -10_000i32..10_000,
            top in -10_000i32..10_000,
            width in 1u32..=8192,
            height in 1u32..=8192,
        ) {
            let r = ClientRect { left, top, width, height };
            let (x, y) = map_abs(ax, ay, r);
            prop_assert!(left <= x && x < left + width as i32);
            prop_assert!(top <= y && y < top + height as i32);
        }
    }
}
