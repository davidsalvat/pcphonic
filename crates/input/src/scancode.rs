//! Key identity: Windows scan code set 1.

/// A key as a Windows set-1 scan code: `0x00nn` (base) or `0xE0nn` (E0-extended), with `nn` in
/// `0x01..=0x7F`. Anything else (break codes, the `E1` Pause sequence) is not a `ScanCode`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ScanCode(u16);

impl ScanCode {
    /// A valid scan code, or `None`.
    pub const fn from_raw(raw: u16) -> Option<Self> {
        let high = raw >> 8;
        let low = raw & 0xFF;
        if (high == 0x00 || high == 0xE0) && low >= 0x01 && low <= 0x7F {
            Some(Self(raw))
        } else {
            None
        }
    }

    /// The raw `u16` (`0x00nn` or `0xE0nn`).
    pub const fn raw(self) -> u16 {
        self.0
    }

    /// The low byte `nn` (what `SendInput` takes in `wScan`).
    pub const fn code(self) -> u8 {
        (self.0 & 0xFF) as u8
    }

    /// Whether this is an E0-extended key (`KEYEVENTF_EXTENDEDKEY`).
    pub const fn is_extended(self) -> bool {
        self.0 >> 8 == 0xE0
    }
}

/// The keys the safety rules name.
pub mod sc {
    use super::ScanCode;

    pub const ESC: ScanCode = ScanCode(0x0001);
    pub const TAB: ScanCode = ScanCode(0x000F);
    pub const ENTER: ScanCode = ScanCode(0x001C);
    pub const LCTRL: ScanCode = ScanCode(0x001D);
    pub const RCTRL: ScanCode = ScanCode(0xE01D);
    pub const LSHIFT: ScanCode = ScanCode(0x002A);
    pub const RSHIFT: ScanCode = ScanCode(0x0036);
    pub const LALT: ScanCode = ScanCode(0x0038);
    pub const RALT: ScanCode = ScanCode(0xE038);
    pub const F4: ScanCode = ScanCode(0x003E);
    pub const LWIN: ScanCode = ScanCode(0xE05B);
    pub const RWIN: ScanCode = ScanCode(0xE05C);
}

/// Left or right Windows key.
pub const fn is_win(k: ScanCode) -> bool {
    k.0 == sc::LWIN.0 || k.0 == sc::RWIN.0
}

/// Left or right Alt.
pub const fn is_alt(k: ScanCode) -> bool {
    k.0 == sc::LALT.0 || k.0 == sc::RALT.0
}

/// Left or right Ctrl.
pub const fn is_ctrl(k: ScanCode) -> bool {
    k.0 == sc::LCTRL.0 || k.0 == sc::RCTRL.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scancode_accepts_base_and_e0_only() {
        assert!(ScanCode::from_raw(0x0001).is_some());
        assert!(ScanCode::from_raw(0xE05B).is_some());
        assert!(ScanCode::from_raw(0x007F).is_some());
        assert!(ScanCode::from_raw(0x0000).is_none());
        assert!(ScanCode::from_raw(0x0080).is_none());
        assert!(ScanCode::from_raw(0xE000).is_none());
        assert!(ScanCode::from_raw(0xE11D).is_none());
        assert!(ScanCode::from_raw(0x011D).is_none());
        assert!(sc::RALT.code() == 0x38 && sc::RALT.is_extended());
        assert!(!sc::LALT.is_extended());
    }

    #[test]
    fn named_keys_have_exact_values() {
        assert_eq!(sc::ESC.raw(), 0x0001);
        assert_eq!(sc::TAB.raw(), 0x000F);
        assert_eq!(sc::ENTER.raw(), 0x001C);
        assert_eq!(sc::LCTRL.raw(), 0x001D);
        assert_eq!(sc::RCTRL.raw(), 0xE01D);
        assert_eq!(sc::LSHIFT.raw(), 0x002A);
        assert_eq!(sc::RSHIFT.raw(), 0x0036);
        assert_eq!(sc::LALT.raw(), 0x0038);
        assert_eq!(sc::RALT.raw(), 0xE038);
        assert_eq!(sc::F4.raw(), 0x003E);
        assert_eq!(sc::LWIN.raw(), 0xE05B);
        assert_eq!(sc::RWIN.raw(), 0xE05C);

        assert!(is_win(sc::LWIN) && is_win(sc::RWIN));
        assert!(!is_win(ScanCode::from_raw(0x005B).unwrap()));
        let all = [
            sc::ESC,
            sc::TAB,
            sc::ENTER,
            sc::LCTRL,
            sc::RCTRL,
            sc::LSHIFT,
            sc::RSHIFT,
            sc::LALT,
            sc::RALT,
            sc::F4,
            sc::LWIN,
            sc::RWIN,
        ];
        for k in all {
            assert_eq!(is_alt(k), k == sc::LALT || k == sc::RALT, "{k:?}");
            assert_eq!(is_ctrl(k), k == sc::LCTRL || k == sc::RCTRL, "{k:?}");
        }
    }
}
