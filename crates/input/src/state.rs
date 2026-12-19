//! The phone's input states (spec §7.2): whole states, not events, so a lost message loses
//! nothing and a repeated one changes nothing.

use crate::scancode::ScanCode;

/// At most this many keys held in one `KeyState`.
pub const MAX_HELD_KEYS: usize = 16;

/// A state the phone sent that the gate cannot represent.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InputError {
    #[error("{count} keys held, at most 16")]
    TooManyKeys { count: usize },
}

/// Every key held on the phone right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyState {
    pub seq: u32,
    /// When the phone sampled it, microseconds on the shared clock.
    pub time_us: u64,
    len: u8,
    keys: [ScanCode; MAX_HELD_KEYS],
}

impl KeyState {
    /// Duplicates are removed keeping the first, order is kept; the 16-key limit applies after
    /// removing duplicates.
    pub fn new(seq: u32, time_us: u64, keys: &[ScanCode]) -> Result<Self, InputError> {
        let mut out = [crate::scancode::sc::ESC; MAX_HELD_KEYS];
        let mut len = 0usize;
        let mut count = 0usize;
        for (i, &k) in keys.iter().enumerate() {
            if keys[..i].contains(&k) {
                continue;
            }
            count += 1;
            if len < MAX_HELD_KEYS {
                out[len] = k;
                len += 1;
            }
        }
        if count > MAX_HELD_KEYS {
            return Err(InputError::TooManyKeys { count });
        }
        Ok(Self {
            seq,
            time_us,
            len: len as u8,
            keys: out,
        })
    }

    /// The held keys, in the phone's order.
    pub fn keys(&self) -> &[ScanCode] {
        &self.keys[..self.len as usize]
    }
}

/// `MouseState.buttons` bits.
pub mod mouse_button {
    pub const LEFT: u8 = 0x01;
    pub const RIGHT: u8 = 0x02;
    pub const MIDDLE: u8 = 0x04;
    pub const X1: u8 = 0x08;
    pub const X2: u8 = 0x10;
    /// Every bit the gate understands; others are ignored.
    pub const KNOWN: u8 = 0x1F;
}

/// The phone's mouse: held buttons, running totals of relative motion and wheel, and an
/// absolute position on the shared window (`0..=65535` per axis).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct MouseState {
    pub seq: u32,
    pub time_us: u64,
    pub buttons: u8,
    pub rel_x_total: i32,
    pub rel_y_total: i32,
    /// Windows wheel units (120 per notch).
    pub wheel_total: i32,
    pub abs_x: u16,
    pub abs_y: u16,
}

/// Gamepad buttons, XInput layout.
pub mod pad_button {
    pub const DPAD_UP: u16 = 0x0001;
    pub const DPAD_DOWN: u16 = 0x0002;
    pub const DPAD_LEFT: u16 = 0x0004;
    pub const DPAD_RIGHT: u16 = 0x0008;
    pub const START: u16 = 0x0010;
    pub const BACK: u16 = 0x0020;
    pub const LEFT_THUMB: u16 = 0x0040;
    pub const RIGHT_THUMB: u16 = 0x0080;
    pub const LB: u16 = 0x0100;
    pub const RB: u16 = 0x0200;
    /// Opens the system overlay; filtered unless the config allows it.
    pub const GUIDE: u16 = 0x0400;
    pub const A: u16 = 0x1000;
    pub const B: u16 = 0x2000;
    pub const X: u16 = 0x4000;
    pub const Y: u16 = 0x8000;
    /// Every bit except the reserved `0x0800`.
    pub const KNOWN: u16 = 0xF7FF;
}

/// One gamepad report: buttons, sticks and triggers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PadReport {
    pub buttons: u16,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    pub lt: u8,
    pub rt: u8,
}

impl PadReport {
    /// Nothing pressed, sticks centred, triggers up.
    pub const NEUTRAL: PadReport = PadReport {
        buttons: 0,
        lx: 0,
        ly: 0,
        rx: 0,
        ry: 0,
        lt: 0,
        rt: 0,
    };
}

/// The phone's gamepad state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GamepadState {
    pub seq: u32,
    pub time_us: u64,
    pub controller: u8,
    pub pad: PadReport,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(n: u16) -> ScanCode {
        ScanCode::from_raw(n).unwrap()
    }

    #[test]
    fn key_state_limits_to_16() {
        let sixteen: Vec<ScanCode> = (0x10..0x20).map(code).collect();
        let ks = KeyState::new(1, 0, &sixteen).unwrap();
        assert_eq!(ks.keys().len(), 16);
        assert_eq!(ks.keys(), &sixteen[..]);

        let seventeen: Vec<ScanCode> = (0x10..0x21).map(code).collect();
        assert_eq!(
            KeyState::new(1, 0, &seventeen),
            Err(InputError::TooManyKeys { count: 17 })
        );

        let (a, b) = (code(0x1E), code(0x30));
        assert_eq!(KeyState::new(1, 0, &[a, b, a]).unwrap().keys(), &[a, b]);

        let mut with_dup = sixteen.clone();
        with_dup.insert(3, sixteen[0]);
        assert_eq!(with_dup.len(), 17);
        let ks = KeyState::new(1, 0, &with_dup).unwrap();
        assert_eq!(ks.keys(), &sixteen[..]);
    }

    #[test]
    fn pad_known_mask_clears_reserved_bit() {
        assert_eq!(pad_button::KNOWN & 0x0800, 0);
        assert_eq!(pad_button::GUIDE, 0x0400);
        assert_eq!(PadReport::NEUTRAL, PadReport::default());
    }
}
