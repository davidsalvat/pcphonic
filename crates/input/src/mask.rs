//! The kinds of input the PC grants a session.

/// A set of input kinds. The bit values travel on the wire (spec §7.4 `want_input`/`granted`)
/// and match WS1 `InputRights`: gamepad `0b001`, touch `0b010`, keyboard and mouse `0b100`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct InputMask(u8);

impl InputMask {
    /// Nothing granted.
    pub const NONE: Self = Self(0);
    /// One virtual gamepad.
    pub const GAMEPAD: Self = Self(0b001);
    /// Touch on the game window: absolute moves, left and right click, wheel.
    pub const TOUCH: Self = Self(0b010);
    /// Full keyboard and mouse.
    pub const KEYBOARD_MOUSE: Self = Self(0b100);
    /// Every kind.
    pub const ALL: Self = Self(0b111);

    /// The wire bits.
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// From wire bits; unknown bits are dropped.
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & Self::ALL.0)
    }

    /// Whether every kind in `other` is in `self`.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Both sets together.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The kinds of `old` that `self` no longer has (what a narrowing takes away).
    pub const fn removed_from(self, old: Self) -> Self {
        Self(old.0 & !self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_bits_round_trip() {
        assert_eq!(InputMask::from_bits(0b101).bits(), 0b101);
        assert_eq!(InputMask::from_bits(0xFF), InputMask::ALL);
        assert_eq!(InputMask::GAMEPAD.bits(), 1);
        assert_eq!(InputMask::TOUCH.bits(), 2);
        assert_eq!(InputMask::KEYBOARD_MOUSE.bits(), 4);
        assert!(InputMask::ALL.contains(InputMask::TOUCH));
        assert!(!InputMask::TOUCH.contains(InputMask::KEYBOARD_MOUSE));
        assert_eq!(
            InputMask::GAMEPAD.removed_from(InputMask::ALL),
            InputMask::from_bits(0b110)
        );
    }
}
