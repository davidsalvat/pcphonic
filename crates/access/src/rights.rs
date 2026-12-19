//! What a device may do with one shared application: view policy, input kinds and their policies.

use serde::{Deserialize, Serialize};

/// A set of input kinds, one bit each (shared contract with `crates/input`'s `InputMask` and the
/// `want_input` / `granted` fields of spec §7.4): gamepad `0b001`, touch `0b010`, keyboard and
/// mouse `0b100`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputRights(u8);

impl InputRights {
    /// No input at all.
    pub const NONE: Self = Self(0);
    /// Gamepad, including the on-screen controller (§6.1 ruling).
    pub const GAMEPAD: Self = Self(0b001);
    /// Touch as click.
    pub const TOUCH: Self = Self(0b010);
    /// Keyboard and mouse.
    pub const KEYBOARD_MOUSE: Self = Self(0b100);
    /// Every kind.
    pub const ALL: Self = Self(0b111);

    /// The wire bits.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// From wire bits; unknown bits are dropped.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & Self::ALL.0)
    }

    /// Kinds in either set.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Kinds in both sets.
    #[must_use]
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Kinds in `self` but not in `other`.
    #[must_use]
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Whether every kind of `other` is in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no kind is set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Whether a device may view and hear a shared application (§6.1). Default: ask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewPolicy {
    /// A prompt on the PC each time.
    #[default]
    Ask,
    /// Without asking.
    Yes,
    /// Never.
    No,
}

/// Whether an administrator phone may use one input kind (§6.1). Default: no.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputPolicy {
    /// Never.
    #[default]
    No,
    /// A prompt on the PC each time.
    Ask,
    /// Without asking.
    Yes,
}

/// Every policy of one (device, application) pair.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppGrants {
    /// Viewing and hearing.
    pub view: ViewPolicy,
    /// Gamepad.
    pub gamepad: InputPolicy,
    /// Touch as click.
    pub touch: InputPolicy,
    /// Keyboard and mouse.
    pub keyboard_mouse: InputPolicy,
}

impl AppGrants {
    /// The input kinds whose policy is `p`.
    #[must_use]
    pub fn kinds_with(&self, p: InputPolicy) -> InputRights {
        let mut out = InputRights::NONE;
        if self.gamepad == p {
            out = out.union(InputRights::GAMEPAD);
        }
        if self.touch == p {
            out = out.union(InputRights::TOUCH);
        }
        if self.keyboard_mouse == p {
            out = out.union(InputRights::KEYBOARD_MOUSE);
        }
        out
    }

    /// Sets the policy of every kind in `kinds` to `p`; other kinds are unchanged.
    pub fn set_kinds(&mut self, kinds: InputRights, p: InputPolicy) {
        if kinds.contains(InputRights::GAMEPAD) {
            self.gamepad = p;
        }
        if kinds.contains(InputRights::TOUCH) {
            self.touch = p;
        }
        if kinds.contains(InputRights::KEYBOARD_MOUSE) {
            self.keyboard_mouse = p;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_bits_match_the_shared_contract() {
        assert_eq!(InputRights::GAMEPAD.bits(), 0b001);
        assert_eq!(InputRights::TOUCH.bits(), 0b010);
        assert_eq!(InputRights::KEYBOARD_MOUSE.bits(), 0b100);
        assert_eq!(InputRights::NONE.bits(), 0);
        assert_eq!(InputRights::ALL.bits(), 0b111);
    }

    #[test]
    fn from_bits_drops_unknown_bits() {
        assert_eq!(InputRights::from_bits(0xFF), InputRights::ALL);
        assert_eq!(InputRights::from_bits(0b1000), InputRights::NONE);
        assert_eq!(InputRights::from_bits(0b101).bits(), 0b101);
    }

    #[test]
    fn set_operations() {
        assert_eq!(
            InputRights::ALL.difference(InputRights::TOUCH),
            InputRights::from_bits(0b101)
        );
        assert!(InputRights::ALL.contains(InputRights::GAMEPAD));
        assert!(!InputRights::GAMEPAD.contains(InputRights::ALL));
        assert!(InputRights::GAMEPAD.contains(InputRights::NONE));
        assert_eq!(
            InputRights::GAMEPAD.union(InputRights::TOUCH),
            InputRights::from_bits(0b011)
        );
        assert_eq!(
            InputRights::ALL.intersection(InputRights::KEYBOARD_MOUSE),
            InputRights::KEYBOARD_MOUSE
        );
        assert!(InputRights::NONE.is_empty());
        assert!(!InputRights::TOUCH.is_empty());
    }

    #[test]
    fn defaults_are_view_ask_input_no() {
        let g = AppGrants::default();
        assert_eq!(g.view, ViewPolicy::Ask);
        assert_eq!(g.gamepad, InputPolicy::No);
        assert_eq!(g.touch, InputPolicy::No);
        assert_eq!(g.keyboard_mouse, InputPolicy::No);
        assert_eq!(InputRights::default(), InputRights::NONE);
    }

    #[test]
    fn kinds_with_collects_matching_policies() {
        let mut g = AppGrants::default();
        g.set_kinds(InputRights::GAMEPAD, InputPolicy::Yes);
        g.set_kinds(InputRights::KEYBOARD_MOUSE, InputPolicy::Ask);
        assert_eq!(g.kinds_with(InputPolicy::Yes), InputRights::GAMEPAD);
        assert_eq!(g.kinds_with(InputPolicy::Ask), InputRights::KEYBOARD_MOUSE);
        assert_eq!(g.kinds_with(InputPolicy::No), InputRights::TOUCH);
        g.set_kinds(InputRights::ALL, InputPolicy::No);
        assert_eq!(g.kinds_with(InputPolicy::No), InputRights::ALL);
    }
}
