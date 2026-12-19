//! The frame-order rule shared by the receiver's stream tracking and the voice stage (spec §2.b).
//!
//! `expected` is the last accepted sequence number plus one. The distance
//! `d = seq.wrapping_sub(expected) as i32` is wrap-aware, so a stream that crosses `u32::MAX`
//! is classified like any other.

/// A sequence number this many frames (1 s) or more behind the expected one means the phone
/// restarted its counter.
pub const RESTART_BEHIND_FRAMES: i32 = 100;
/// A forward jump of this many frames (3 s, when a silent phone already ends the session) or
/// more is a restart too, not frames lost in transit.
pub const RESTART_AHEAD_FRAMES: i32 = 300;
/// Longest gap, in frames (50 ms), that the voice stage fills with concealment frames.
pub const MAX_CONCEAL_FRAMES: u32 = 5;

/// Where a frame falls against the expected sequence number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SeqClass {
    /// The expected frame.
    InOrder,
    /// `k` frames (1 ..= [`MAX_CONCEAL_FRAMES`]) are missing before this one.
    Gap(u32),
    /// More than [`MAX_CONCEAL_FRAMES`] frames are missing, but not a restart.
    LongGap,
    /// The phone restarted its counter (far behind or far ahead).
    Restart,
    /// Late or duplicate: its slot has already passed.
    Late,
}

/// Classifies `seq` against `expected` (spec §2.b table).
pub fn classify(seq: u32, expected: u32) -> SeqClass {
    let d = seq.wrapping_sub(expected) as i32;
    if d == 0 {
        SeqClass::InOrder
    } else if d >= RESTART_AHEAD_FRAMES || d <= -RESTART_BEHIND_FRAMES {
        SeqClass::Restart
    } else if d < 0 {
        SeqClass::Late
    } else if d as u32 <= MAX_CONCEAL_FRAMES {
        SeqClass::Gap(d as u32)
    } else {
        SeqClass::LongGap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_table() {
        let e = 1_000u32;
        let at = |d: i64| classify((i64::from(e) + d) as u32, e);
        assert_eq!(at(-1_000), SeqClass::Restart);
        assert_eq!(at(-100), SeqClass::Restart);
        assert_eq!(at(-99), SeqClass::Late);
        assert_eq!(at(-1), SeqClass::Late);
        assert_eq!(at(0), SeqClass::InOrder);
        assert_eq!(at(1), SeqClass::Gap(1));
        assert_eq!(at(3), SeqClass::Gap(3));
        assert_eq!(at(5), SeqClass::Gap(5));
        assert_eq!(at(6), SeqClass::LongGap);
        assert_eq!(at(299), SeqClass::LongGap);
        assert_eq!(at(300), SeqClass::Restart);
        assert_eq!(at(1_000_000), SeqClass::Restart);

        // Across the u32 wrap, in both directions.
        let e = u32::MAX - 1;
        let at = |d: i64| classify((i64::from(e) + d).rem_euclid(1 << 32) as u32, e);
        for (d, class) in [
            (-100, SeqClass::Restart),
            (-99, SeqClass::Late),
            (-1, SeqClass::Late),
            (0, SeqClass::InOrder),
            (1, SeqClass::Gap(1)),
            (2, SeqClass::Gap(2)),
            (5, SeqClass::Gap(5)),
            (6, SeqClass::LongGap),
            (299, SeqClass::LongGap),
            (300, SeqClass::Restart),
        ] {
            assert_eq!(at(d), class, "d {d} across the wrap");
        }
        let e = 2u32;
        assert_eq!(classify(u32::MAX, e), SeqClass::Late, "3 behind, wrapped");
        assert_eq!(classify(u32::MAX - 97, e), SeqClass::Restart, "100 behind");
        assert_eq!(classify(u32::MAX - 96, e), SeqClass::Late, "99 behind");
        // Exactly half the range away: a restart, never a gap.
        assert_eq!(classify(e.wrapping_add(1 << 31), e), SeqClass::Restart);
    }
}
