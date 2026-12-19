//! Wrap-safe serial-number comparisons (RFC 1982) for frame ids and report sequence numbers.

/// True when frame `a` is newer than frame `b`, across the `u32::MAX → 0` wrap.
pub fn frame_newer(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

/// Signed shortest distance from `b` to `a` (positive when `a` is newer).
pub fn frame_distance(a: u32, b: u32) -> i64 {
    i64::from(a.wrapping_sub(b) as i32)
}

/// True when `a` is newer than `b`, across the `u16` wrap.
pub fn seq16_newer(a: u16, b: u16) -> bool {
    (a.wrapping_sub(b) as i16) > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_newer_across_wrap() {
        assert!(frame_newer(0, u32::MAX));
        assert!(frame_newer(5, u32::MAX - 5));
        assert!(!frame_newer(u32::MAX, 0));
        assert!(!frame_newer(7, 7));
    }

    #[test]
    fn frame_distance_signed() {
        assert_eq!(frame_distance(2, u32::MAX), 3);
        assert_eq!(frame_distance(u32::MAX, 2), -3);
    }

    #[test]
    fn seq16_newer_across_wrap() {
        assert!(seq16_newer(0, 65_535));
        assert!(!seq16_newer(65_535, 0));
        assert!(!seq16_newer(9, 9));
    }
}
