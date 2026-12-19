//! Mouse state diffing: running totals become deltas, absolute positions map into the shared
//! window, buttons are pressed only when granted and on the window.

use crate::action::{Actions, InjectAction, MouseButton};
use crate::mask::InputMask;
use crate::state::{MouseState, mouse_button};
use crate::target::{ClientRect, map_abs};

/// What the grant lets the mouse do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MouseRights {
    /// Relative motion (camera look); keyboard-and-mouse only.
    pub relative: bool,
    /// The buttons that may be pressed.
    pub buttons: u8,
}

impl MouseRights {
    /// Keyboard and mouse: everything. Touch only: absolute moves, left and right click and the
    /// wheel (tap, long press, two-finger scroll; spec §6.5). Neither: no mouse at all.
    pub(crate) fn from_mask(m: InputMask) -> Option<Self> {
        if m.contains(InputMask::KEYBOARD_MOUSE) {
            Some(Self {
                relative: true,
                buttons: mouse_button::KNOWN,
            })
        } else if m.contains(InputMask::TOUCH) {
            Some(Self {
                relative: false,
                buttons: mouse_button::LEFT | mouse_button::RIGHT,
            })
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MouseCounters {
    pub dropped_not_granted: u32,
    pub dropped_outside: u32,
}

/// `totals`: the last running totals seen (x, y, wheel), the baseline for the next deltas.
/// `last_abs`: the last absolute position moved to. Buttons as bit sets: `desired` on the
/// phone, `injected` pressed by the PC, `suppressed` held on the phone but off until released.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MouseTracker {
    totals: Option<(i32, i32, i32)>,
    last_abs: Option<(u16, u16)>,
    desired: u8,
    injected: u8,
    suppressed: u8,
}

impl MouseTracker {
    pub(crate) fn apply(
        &mut self,
        s: &MouseState,
        rights: MouseRights,
        client: ClientRect,
        cursor_inside: bool,
        out: &mut Actions,
        c: &mut MouseCounters,
    ) {
        self.desired = s.buttons & mouse_button::KNOWN;
        self.suppressed &= self.desired;

        // (1) Absolute position. `placed`: the cursor was just put inside the window.
        let abs = (s.abs_x, s.abs_y);
        let mut placed = false;
        if self.last_abs != Some(abs) {
            let (x, y) = map_abs(abs.0, abs.1, client);
            if out.push(InjectAction::MouseMoveTo { x, y }) {
                self.last_abs = Some(abs);
                placed = true;
            }
        }
        // Where the cursor is now, before this state's relative motion: on the window.
        let on_window = cursor_inside || placed;

        // (2) Releases.
        for b in MouseButton::ALL {
            let bit = b.bit();
            if self.injected & bit != 0
                && self.desired & bit == 0
                && out.push(InjectAction::MouseButtonUp(b))
            {
                self.injected &= !bit;
            }
        }

        // (3) Presses, before the relative motion, so they land where the cursor is now.
        for b in MouseButton::ALL {
            let bit = b.bit();
            if self.desired & bit == 0 || (self.injected | self.suppressed) & bit != 0 {
                continue;
            }
            if rights.buttons & bit == 0 {
                self.suppressed |= bit;
                c.dropped_not_granted = c.dropped_not_granted.saturating_add(1);
            } else if !on_window {
                self.suppressed |= bit;
                c.dropped_outside = c.dropped_outside.saturating_add(1);
            } else if out.push(InjectAction::MouseButtonDown(b)) {
                self.injected |= bit;
            }
        }

        // (4) Relative motion since the baseline.
        let prev = self.totals;
        if let Some((px, py, _)) = prev {
            let dx = s.rel_x_total.wrapping_sub(px);
            let dy = s.rel_y_total.wrapping_sub(py);
            if dx != 0 || dy != 0 {
                if rights.relative {
                    let _ = out.push(InjectAction::MouseMoveBy { dx, dy });
                } else {
                    c.dropped_not_granted = c.dropped_not_granted.saturating_add(1);
                }
            }
        }

        // (5) Wheel since the baseline, only over the window (it scrolls what is under the
        // cursor).
        if let Some((_, _, pw)) = prev {
            let delta = s.wheel_total.wrapping_sub(pw);
            if delta != 0 {
                if on_window {
                    let _ = out.push(InjectAction::MouseWheel { delta });
                } else {
                    c.dropped_outside = c.dropped_outside.saturating_add(1);
                }
            }
        }

        self.rebase(s);
    }

    /// Moves only the totals baseline to `s`: its motion is consumed, never replayed.
    pub(crate) fn rebase(&mut self, s: &MouseState) {
        self.totals = Some((s.rel_x_total, s.rel_y_total, s.wheel_total));
    }

    /// Releases every pressed button and latches the buttons held in `s`; the next accepted
    /// state moves to its absolute position again.
    pub(crate) fn hold_off(&mut self, s: &MouseState, out: &mut Actions) {
        self.release_injected(out);
        self.rebase(s);
        self.desired = s.buttons & mouse_button::KNOWN;
        self.suppressed = self.desired;
        self.last_abs = None;
    }

    /// Releases every pressed button; buttons still held on the phone stay off until released.
    pub(crate) fn release_all(&mut self, out: &mut Actions) {
        self.release_injected(out);
        self.suppressed = self.desired;
        self.last_abs = None;
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn any_held(&self) -> bool {
        self.injected != 0
    }

    /// A refused release keeps its button pressed, so the next release retries it.
    fn release_injected(&mut self, out: &mut Actions) {
        for b in MouseButton::ALL {
            if self.injected & b.bit() != 0 && out.push(InjectAction::MouseButtonUp(b)) {
                self.injected &= !b.bit();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::InjectAction::*;
    use crate::action::MouseButton::*;
    use crate::state::mouse_button::{LEFT, MIDDLE, RIGHT, X1};

    const RECT: ClientRect = ClientRect {
        left: 100,
        top: 50,
        width: 1920,
        height: 1080,
    };

    fn km() -> MouseRights {
        MouseRights::from_mask(InputMask::KEYBOARD_MOUSE).unwrap()
    }

    fn st(totals: (i32, i32, i32), abs: (u16, u16), buttons: u8) -> MouseState {
        MouseState {
            seq: 0,
            time_us: 0,
            buttons,
            rel_x_total: totals.0,
            rel_y_total: totals.1,
            wheel_total: totals.2,
            abs_x: abs.0,
            abs_y: abs.1,
        }
    }

    const MID: (u16, u16) = (32768, 32768);

    #[derive(Default)]
    struct T {
        t: MouseTracker,
        c: MouseCounters,
    }

    impl T {
        fn apply_with(
            &mut self,
            s: MouseState,
            rights: MouseRights,
            inside: bool,
        ) -> Vec<InjectAction> {
            let mut out = Actions::new();
            self.t
                .apply(&s, rights, RECT, inside, &mut out, &mut self.c);
            out.as_slice().to_vec()
        }
        fn apply(&mut self, s: MouseState) -> Vec<InjectAction> {
            self.apply_with(s, km(), true)
        }
    }

    #[test]
    fn rights_from_mask() {
        assert_eq!(
            MouseRights::from_mask(InputMask::KEYBOARD_MOUSE),
            Some(MouseRights {
                relative: true,
                buttons: 0x1F
            })
        );
        assert_eq!(
            MouseRights::from_mask(InputMask::TOUCH),
            Some(MouseRights {
                relative: false,
                buttons: 0x03
            })
        );
        assert_eq!(
            MouseRights::from_mask(InputMask::TOUCH.union(InputMask::KEYBOARD_MOUSE)),
            Some(MouseRights {
                relative: true,
                buttons: 0x1F
            })
        );
        assert_eq!(MouseRights::from_mask(InputMask::GAMEPAD), None);
        assert_eq!(MouseRights::from_mask(InputMask::NONE), None);
    }

    #[test]
    fn first_state_moves_to_abs_and_sets_baseline() {
        let mut t = T::default();
        assert_eq!(
            t.apply(st((500, -20, 240), MID, 0)),
            [MouseMoveTo { x: 1060, y: 590 }]
        );
    }

    #[test]
    fn totals_become_deltas() {
        let mut t = T::default();
        t.apply(st((500, -20, 240), MID, 0));
        assert_eq!(
            t.apply(st((510, -25, 480), MID, 0)),
            [MouseMoveBy { dx: 10, dy: -5 }, MouseWheel { delta: 240 }]
        );
    }

    #[test]
    fn lost_state_loses_no_motion() {
        let mut t = T::default();
        t.apply(st((0, 0, 0), MID, 0));
        // The state with total 10 never arrives.
        assert_eq!(
            t.apply(st((30, 0, 0), MID, 0)),
            [MouseMoveBy { dx: 30, dy: 0 }]
        );
    }

    #[test]
    fn totals_wrap() {
        let mut t = T::default();
        t.apply(st((i32::MAX - 5, 0, 0), MID, 0));
        assert_eq!(
            t.apply(st((i32::MIN + 4, 0, 0), MID, 0)),
            [MouseMoveBy { dx: 10, dy: 0 }]
        );
        let mut t = T::default();
        t.apply(st((i32::MIN + 2, 0, 0), MID, 0));
        assert_eq!(
            t.apply(st((i32::MAX - 2, 0, 0), MID, 0)),
            [MouseMoveBy { dx: -5, dy: 0 }]
        );
    }

    #[test]
    fn move_comes_before_click() {
        let mut t = T::default();
        t.apply(st((0, 0, 0), MID, 0));
        let out = t.apply(st((0, 0, 0), (0, 0), LEFT));
        assert_eq!(out, [MouseMoveTo { x: 100, y: 50 }, MouseButtonDown(Left)]);
        assert!(t.t.any_held());
        assert_eq!(t.apply(st((0, 0, 0), (0, 0), 0)), [MouseButtonUp(Left)]);
        assert!(!t.t.any_held());
    }

    #[test]
    fn touch_only_drops_relative_and_extra_buttons() {
        let touch = MouseRights::from_mask(InputMask::TOUCH).unwrap();
        let mut t = T::default();
        t.apply_with(st((0, 0, 0), MID, 0), touch, true);
        assert_eq!(
            t.apply_with(st((40, 40, 0), MID, LEFT | MIDDLE | X1), touch, true),
            [MouseButtonDown(Left)]
        );
        assert_eq!(t.c.dropped_not_granted, 3);
        assert_eq!(
            t.apply_with(st((40, 40, -120), MID, LEFT | MIDDLE | X1), touch, true),
            [MouseWheel { delta: -120 }]
        );
    }

    #[test]
    fn relative_click_outside_window_is_suppressed() {
        let mut t = T::default();
        t.apply(st((0, 0, 0), MID, 0));
        assert_eq!(t.apply_with(st((0, 0, 0), MID, LEFT), km(), false), []);
        assert_eq!(t.c.dropped_outside, 1);
        assert_eq!(t.apply(st((0, 0, 0), MID, LEFT)), []);
        assert_eq!(t.apply(st((0, 0, 0), MID, 0)), []);
        assert_eq!(t.apply(st((0, 0, 0), MID, LEFT)), [MouseButtonDown(Left)]);
    }

    #[test]
    fn stale_motion_is_rebased_not_replayed() {
        let mut t = T::default();
        t.apply(st((0, 0, 0), MID, 0));
        t.t.rebase(&st((900, 300, 0), MID, 0));
        assert_eq!(
            t.apply(st((905, 300, 0), MID, 0)),
            [MouseMoveBy { dx: 5, dy: 0 }]
        );
    }

    #[test]
    fn release_all_latches_buttons_and_recentres() {
        let mut t = T::default();
        t.apply(st((0, 0, 0), MID, 0));
        t.apply(st((0, 0, 0), MID, RIGHT));
        let mut out = Actions::new();
        t.t.release_all(&mut out);
        assert_eq!(out.as_slice(), [MouseButtonUp(Right)]);
        assert_eq!(
            t.apply(st((0, 0, 0), MID, RIGHT)),
            [MouseMoveTo { x: 1060, y: 590 }]
        );
    }

    #[test]
    fn hold_off_releases_latches_and_rebases() {
        let mut t = T::default();
        t.apply(st((0, 0, 0), MID, 0));
        t.apply(st((0, 0, 0), MID, LEFT));
        let mut out = Actions::new();
        t.t.hold_off(&st((50, 0, 0), MID, LEFT | RIGHT), &mut out);
        assert_eq!(out.as_slice(), [MouseButtonUp(Left)]);
        assert_eq!(
            t.apply(st((52, 0, 0), MID, LEFT | RIGHT)),
            [
                MouseMoveTo { x: 1060, y: 590 },
                MouseMoveBy { dx: 2, dy: 0 }
            ]
        );
    }

    #[test]
    fn press_lands_before_relative_motion() {
        let mut t = T::default();
        t.apply(st((0, 0, 0), MID, 0));
        assert_eq!(
            t.apply_with(st((100_000, 0, 0), (100, 32768), LEFT), km(), false),
            [
                MouseMoveTo { x: 103, y: 590 },
                MouseButtonDown(Left),
                MouseMoveBy { dx: 100_000, dy: 0 }
            ]
        );
    }

    #[test]
    fn wheel_outside_window_is_dropped() {
        let mut t = T::default();
        t.apply(st((0, 0, 0), MID, 0));
        assert_eq!(t.apply_with(st((0, 0, 120), MID, 0), km(), false), []);
        assert_eq!(t.c.dropped_outside, 1);
        assert_eq!(
            t.apply(st((0, 0, 240), MID, 0)),
            [MouseWheel { delta: 120 }]
        );
    }

    #[test]
    fn refused_button_release_is_retried() {
        let mut t = T::default();
        t.apply(st((0, 0, 0), MID, LEFT));
        let mut full = Actions::new();
        for _ in 0..crate::action::ACTIONS_CAP {
            full.push(MouseWheel { delta: 0 });
        }
        t.t.release_all(&mut full);
        assert!(t.t.any_held());
        let mut out = Actions::new();
        t.t.release_all(&mut out);
        assert_eq!(out.as_slice(), [MouseButtonUp(Left)]);
        assert!(!t.t.any_held());
    }

    #[test]
    fn reset_forgets_everything() {
        let mut t = T::default();
        t.apply(st((0, 0, 0), MID, LEFT));
        t.t.reset();
        assert!(!t.t.any_held());
        assert_eq!(
            t.apply(st((7, 0, 0), MID, LEFT)),
            [MouseMoveTo { x: 1060, y: 590 }, MouseButtonDown(Left)]
        );
    }

    #[test]
    fn unknown_button_bits_ignored() {
        let mut t = T::default();
        t.apply(st((0, 0, 0), MID, 0));
        assert_eq!(t.apply(st((0, 0, 0), MID, 0xE0)), []);
    }
}
