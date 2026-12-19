//! Gamepad report filtering: the reserved bit always cleared, Guide cleared unless allowed,
//! buttons held across a release-all kept off until the phone releases them.

use crate::action::{Actions, InjectAction};
use crate::state::{PadReport, pad_button};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PadCounters {
    pub guide_filtered: u32,
}

/// `last`: the report the virtual pad has now. `desired_buttons`: held on the phone.
/// `suppressed`: held on the phone but off until released.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PadTracker {
    last: PadReport,
    desired_buttons: u16,
    suppressed: u16,
}

impl PadTracker {
    pub(crate) fn apply(
        &mut self,
        pad: &PadReport,
        allow_guide: bool,
        out: &mut Actions,
        c: &mut PadCounters,
    ) {
        let previous = self.desired_buttons;
        self.desired_buttons = pad.buttons & pad_button::KNOWN;
        self.suppressed &= self.desired_buttons;

        let mut buttons = self.desired_buttons & !self.suppressed;
        if !allow_guide && buttons & pad_button::GUIDE != 0 {
            buttons &= !pad_button::GUIDE;
            if previous & pad_button::GUIDE == 0 {
                c.guide_filtered = c.guide_filtered.saturating_add(1);
            }
        }

        let report = PadReport { buttons, ..*pad };
        if report != self.last && out.push(InjectAction::Pad(report)) {
            self.last = report;
        }
    }

    /// Sends the pad to neutral and latches the buttons held in `pad`.
    pub(crate) fn hold_off(&mut self, pad: &PadReport, out: &mut Actions) {
        self.go_neutral(out);
        self.desired_buttons = pad.buttons & pad_button::KNOWN;
        self.suppressed = self.desired_buttons;
    }

    /// Sends the pad to neutral; buttons still held on the phone stay off until released.
    /// Sticks and triggers resume with the next state.
    pub(crate) fn release_all(&mut self, out: &mut Actions) {
        self.go_neutral(out);
        self.suppressed = self.desired_buttons;
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn any_held(&self) -> bool {
        self.last != PadReport::NEUTRAL
    }

    /// A refused neutral report keeps `last`, so the next release retries it.
    fn go_neutral(&mut self, out: &mut Actions) {
        if self.last != PadReport::NEUTRAL && out.push(InjectAction::Pad(PadReport::NEUTRAL)) {
            self.last = PadReport::NEUTRAL;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::pad_button::{A, B, GUIDE};

    #[derive(Default)]
    struct T {
        t: PadTracker,
        c: PadCounters,
    }

    impl T {
        fn apply_with(&mut self, pad: PadReport, allow_guide: bool) -> Vec<InjectAction> {
            let mut out = Actions::new();
            self.t.apply(&pad, allow_guide, &mut out, &mut self.c);
            out.as_slice().to_vec()
        }
        fn apply(&mut self, pad: PadReport) -> Vec<InjectAction> {
            self.apply_with(pad, false)
        }
        fn release_all(&mut self) -> Vec<InjectAction> {
            let mut out = Actions::new();
            self.t.release_all(&mut out);
            out.as_slice().to_vec()
        }
    }

    fn buttons(b: u16) -> PadReport {
        PadReport {
            buttons: b,
            ..PadReport::NEUTRAL
        }
    }

    #[test]
    fn state_change_emits_report_once() {
        let mut t = T::default();
        let p = PadReport {
            buttons: A,
            lx: 1200,
            ..PadReport::NEUTRAL
        };
        assert_eq!(t.apply(p), [InjectAction::Pad(p)]);
        assert!(t.t.any_held());
        assert_eq!(t.apply(p), []);
    }

    #[test]
    fn guide_filtered_by_default() {
        let mut t = T::default();
        assert_eq!(t.apply(buttons(GUIDE | A)), [InjectAction::Pad(buttons(A))]);
        assert_eq!(t.c.guide_filtered, 1);
        assert_eq!(t.apply(buttons(GUIDE | A)), []);
        assert_eq!(t.c.guide_filtered, 1);
        assert_eq!(t.apply(buttons(0)), [InjectAction::Pad(PadReport::NEUTRAL)]);
        assert_eq!(t.apply(buttons(GUIDE)), []);
        assert_eq!(t.c.guide_filtered, 2);
    }

    #[test]
    fn guide_passes_when_allowed() {
        let mut t = T::default();
        assert_eq!(
            t.apply_with(buttons(GUIDE), true),
            [InjectAction::Pad(buttons(0x0400))]
        );
        assert_eq!(t.c.guide_filtered, 0);
    }

    #[test]
    fn reserved_bit_cleared() {
        let mut t = T::default();
        assert_eq!(
            t.apply(buttons(0x0800 | B)),
            [InjectAction::Pad(buttons(B))]
        );
    }

    #[test]
    fn release_all_goes_neutral_and_latches_buttons_not_axes() {
        let mut t = T::default();
        let held = PadReport {
            buttons: A,
            lx: 30000,
            rt: 255,
            ..PadReport::NEUTRAL
        };
        t.apply(held);
        assert_eq!(t.release_all(), [InjectAction::Pad(PadReport::NEUTRAL)]);
        assert!(!t.t.any_held());
        let axes_only = PadReport { buttons: 0, ..held };
        assert_eq!(t.apply(held), [InjectAction::Pad(axes_only)]);
        assert_eq!(t.apply(axes_only), []);
        assert_eq!(t.apply(held), [InjectAction::Pad(held)]);
    }

    #[test]
    fn release_all_when_neutral_emits_nothing() {
        assert_eq!(T::default().release_all(), []);
    }

    #[test]
    fn refused_neutral_is_retried() {
        let mut t = T::default();
        t.apply(buttons(A));
        let mut full = Actions::new();
        for _ in 0..crate::action::ACTIONS_CAP {
            full.push(InjectAction::Pad(PadReport::NEUTRAL));
        }
        t.t.release_all(&mut full);
        assert!(t.t.any_held());
        assert_eq!(t.release_all(), [InjectAction::Pad(PadReport::NEUTRAL)]);
        assert!(!t.t.any_held());
    }

    #[test]
    fn hold_off_goes_neutral_and_latches() {
        let mut t = T::default();
        t.apply(buttons(A));
        let mut out = Actions::new();
        t.t.hold_off(&buttons(A | B), &mut out);
        assert_eq!(out.as_slice(), [InjectAction::Pad(PadReport::NEUTRAL)]);
        assert_eq!(t.apply(buttons(A | B)), []);
        assert_eq!(t.apply(buttons(A)), []);
        assert_eq!(t.apply(buttons(A | B)), [InjectAction::Pad(buttons(B))]);
        t.t.reset();
        assert!(!t.t.any_held());
    }
}
