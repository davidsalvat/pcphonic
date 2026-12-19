//! What the gate asks the platform to inject, in a caller-owned fixed-capacity list.

use crate::scancode::ScanCode;
use crate::state::{PadReport, mouse_button};

/// A mouse button the gate can press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    X1,
    X2,
}

impl MouseButton {
    /// Every button, in the order the gate emits them.
    pub const ALL: [MouseButton; 5] = [
        MouseButton::Left,
        MouseButton::Right,
        MouseButton::Middle,
        MouseButton::X1,
        MouseButton::X2,
    ];

    /// The `MouseState.buttons` bit.
    pub const fn bit(self) -> u8 {
        match self {
            MouseButton::Left => mouse_button::LEFT,
            MouseButton::Right => mouse_button::RIGHT,
            MouseButton::Middle => mouse_button::MIDDLE,
            MouseButton::X1 => mouse_button::X1,
            MouseButton::X2 => mouse_button::X2,
        }
    }
}

/// One thing to inject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InjectAction {
    KeyDown(ScanCode),
    KeyUp(ScanCode),
    /// Screen pixels on the virtual desktop, inside the shared window's client area.
    MouseMoveTo {
        x: i32,
        y: i32,
    },
    MouseMoveBy {
        dx: i32,
        dy: i32,
    },
    MouseButtonDown(MouseButton),
    MouseButtonUp(MouseButton),
    /// Windows wheel units (120 per notch).
    MouseWheel {
        delta: i32,
    },
    /// The whole virtual-pad report to send.
    Pad(PadReport),
}

/// Room for the worst single call: a dead-man release (16 keys, 5 buttons, 1 pad) plus 16 key
/// presses is 38.
pub const ACTIONS_CAP: usize = 48;

/// A fixed-capacity list of actions. The gate appends; the caller clears.
#[derive(Clone, Debug)]
pub struct Actions {
    len: usize,
    /// Pushes refused since the gate last took the count.
    refused: u32,
    buf: [InjectAction; ACTIONS_CAP],
}

impl Actions {
    pub const fn new() -> Self {
        Self {
            len: 0,
            refused: 0,
            buf: [InjectAction::MouseWheel { delta: 0 }; ACTIONS_CAP],
        }
    }

    pub fn as_slice(&self) -> &[InjectAction] {
        &self.buf[..self.len]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// `false`, and nothing stored, when full.
    pub(crate) fn push(&mut self, a: InjectAction) -> bool {
        match self.buf.get_mut(self.len) {
            Some(slot) => {
                *slot = a;
                self.len += 1;
                true
            }
            None => {
                self.refused = self.refused.saturating_add(1);
                false
            }
        }
    }

    /// The pushes refused and not yet taken.
    pub(crate) fn refused(&self) -> u32 {
        self.refused
    }

    /// The pushes refused since the last call; resets the count.
    pub(crate) fn take_refused(&mut self) -> u32 {
        core::mem::take(&mut self.refused)
    }
}

impl Default for Actions {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_hold_48_and_refuse_the_49th() {
        let mut a = Actions::new();
        for i in 0..48 {
            assert!(a.push(InjectAction::MouseWheel { delta: i }));
        }
        assert!(!a.push(InjectAction::MouseWheel { delta: 48 }));
        assert_eq!(a.len(), 48);
        assert_eq!(
            a.as_slice().last(),
            Some(&InjectAction::MouseWheel { delta: 47 })
        );
        a.clear();
        assert!(a.is_empty());
    }

    #[test]
    fn mouse_button_bits() {
        let bits: Vec<u8> = MouseButton::ALL.iter().map(|b| b.bit()).collect();
        assert_eq!(bits, [0x01, 0x02, 0x04, 0x08, 0x10]);
    }
}
