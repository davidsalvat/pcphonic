//! Key state diffing: the phone's held keys against what the PC injected, with the Windows key
//! and the system combinations (Alt+F4, Alt+Tab, Alt+Esc, Ctrl+Esc, Ctrl+Shift+Esc) blocked.

use crate::action::{Actions, InjectAction};
use crate::scancode::{ScanCode, is_alt, is_ctrl, is_win, sc};
use crate::state::MAX_HELD_KEYS;

/// At most 16 keys, insertion order kept.
#[derive(Clone, Copy, Debug)]
pub(crate) struct KeySet {
    len: usize,
    keys: [ScanCode; MAX_HELD_KEYS],
}

impl Default for KeySet {
    fn default() -> Self {
        Self {
            len: 0,
            keys: [sc::ESC; MAX_HELD_KEYS],
        }
    }
}

impl KeySet {
    pub(crate) fn contains(&self, k: ScanCode) -> bool {
        self.keys[..self.len].contains(&k)
    }

    /// No-op if present or full.
    pub(crate) fn insert(&mut self, k: ScanCode) {
        if self.len < MAX_HELD_KEYS && !self.contains(k) {
            self.keys[self.len] = k;
            self.len += 1;
        }
    }

    pub(crate) fn remove(&mut self, k: ScanCode) {
        if let Some(i) = self.keys[..self.len].iter().position(|&x| x == k) {
            self.keys.copy_within(i + 1..self.len, i);
            self.len -= 1;
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = ScanCode> + '_ {
        self.keys[..self.len].iter().copied()
    }

    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    fn set_from(&mut self, keys: &[ScanCode]) {
        self.clear();
        for &k in keys {
            self.insert(k);
        }
    }

    fn any(&self, f: impl Fn(ScanCode) -> bool) -> bool {
        self.iter().any(f)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeyCounters {
    pub blocked_combos: u32,
    pub blocked_win: u32,
}

/// `desired`: what the phone holds. `injected`: what the PC pressed and has not released.
/// `suppressed`: held on the phone but never to be pressed until the phone releases it (blocked,
/// or held across a release-all).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeyTracker {
    desired: KeySet,
    injected: KeySet,
    suppressed: KeySet,
}

impl KeyTracker {
    pub(crate) fn apply(&mut self, keys: &[ScanCode], out: &mut Actions, c: &mut KeyCounters) {
        self.desired.set_from(keys);
        let mut kept = KeySet::default();
        for k in self.suppressed.iter() {
            if self.desired.contains(k) {
                kept.insert(k);
            }
        }
        self.suppressed = kept;

        // Releases first, in injection order.
        let injected = self.injected;
        for k in injected.iter() {
            if !self.desired.contains(k) && out.push(InjectAction::KeyUp(k)) {
                self.injected.remove(k);
            }
        }

        // Presses in the phone's order, so a modifier earlier in the list counts for a later
        // trigger.
        let desired = self.desired;
        for k in desired.iter() {
            if self.injected.contains(k) || self.suppressed.contains(k) {
                continue;
            }
            if is_win(k) {
                self.suppressed.insert(k);
                c.blocked_win = c.blocked_win.saturating_add(1);
            } else if self.is_blocked_chord(k) {
                self.suppressed.insert(k);
                c.blocked_combos = c.blocked_combos.saturating_add(1);
            } else if out.push(InjectAction::KeyDown(k)) {
                self.injected.insert(k);
            }
        }
    }

    fn is_blocked_chord(&self, k: ScanCode) -> bool {
        let alt_down = self.injected.any(is_alt);
        let ctrl_down = self.injected.any(is_ctrl);
        ((k == sc::F4 || k == sc::TAB || k == sc::ESC) && alt_down) || (k == sc::ESC && ctrl_down)
    }

    /// Releases every injected key and latches `keys` until the phone releases each.
    pub(crate) fn hold_off(&mut self, keys: &[ScanCode], out: &mut Actions) {
        self.release_injected(out);
        self.desired.set_from(keys);
        self.suppressed = self.desired;
    }

    /// Releases every injected key; keys still held on the phone stay off until released.
    pub(crate) fn release_all(&mut self, out: &mut Actions) {
        self.release_injected(out);
        self.suppressed = self.desired;
    }

    pub(crate) fn reset(&mut self) {
        self.desired.clear();
        self.injected.clear();
        self.suppressed.clear();
    }

    pub(crate) fn any_held(&self) -> bool {
        self.injected.len() > 0
    }

    /// A refused release keeps its key injected, so the next release retries it.
    fn release_injected(&mut self, out: &mut Actions) {
        let injected = self.injected;
        for k in injected.iter() {
            if out.push(InjectAction::KeyUp(k)) {
                self.injected.remove(k);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::InjectAction::{KeyDown, KeyUp};
    use crate::scancode::sc::*;

    fn k(raw: u16) -> ScanCode {
        ScanCode::from_raw(raw).unwrap()
    }
    fn a() -> ScanCode {
        k(0x001E)
    }
    fn r() -> ScanCode {
        k(0x0013)
    }
    fn w() -> ScanCode {
        k(0x0011)
    }

    struct T {
        t: KeyTracker,
        c: KeyCounters,
    }

    impl T {
        fn new() -> Self {
            Self {
                t: KeyTracker::default(),
                c: KeyCounters::default(),
            }
        }
        fn apply(&mut self, keys: &[ScanCode]) -> Vec<InjectAction> {
            let mut out = Actions::new();
            self.t.apply(keys, &mut out, &mut self.c);
            out.as_slice().to_vec()
        }
        fn release_all(&mut self) -> Vec<InjectAction> {
            let mut out = Actions::new();
            self.t.release_all(&mut out);
            out.as_slice().to_vec()
        }
        fn hold_off(&mut self, keys: &[ScanCode]) -> Vec<InjectAction> {
            let mut out = Actions::new();
            self.t.hold_off(keys, &mut out);
            out.as_slice().to_vec()
        }
    }

    #[test]
    fn press_then_release_emits_down_then_up() {
        let mut t = T::new();
        assert_eq!(t.apply(&[w()]), [KeyDown(w())]);
        assert!(t.t.any_held());
        assert_eq!(t.apply(&[w()]), []);
        assert_eq!(t.apply(&[]), [KeyUp(w())]);
        assert!(!t.t.any_held());
    }

    #[test]
    fn releases_come_before_presses() {
        let mut t = T::new();
        t.apply(&[w(), a()]);
        assert_eq!(t.apply(&[a(), r()]), [KeyUp(w()), KeyDown(r())]);
    }

    #[test]
    fn win_is_never_injected() {
        let mut t = T::new();
        assert_eq!(t.apply(&[LWIN]), []);
        assert_eq!(t.c.blocked_win, 1);
        assert_eq!(t.apply(&[LWIN, r()]), [KeyDown(r())]);
        assert_eq!(t.c.blocked_win, 1);
        assert_eq!(t.apply(&[]), [KeyUp(r())]);
        assert_eq!(t.apply(&[RWIN]), []);
        assert_eq!(t.c.blocked_win, 2);
    }

    #[test]
    fn alt_f4_alt_tab_alt_esc_blocked() {
        for (alt, trigger) in [(LALT, F4), (RALT, TAB), (LALT, ESC)] {
            let mut t = T::new();
            assert_eq!(t.apply(&[alt, trigger]), [KeyDown(alt)]);
            assert_eq!(t.c.blocked_combos, 1);
        }
    }

    #[test]
    fn ctrl_esc_and_ctrl_shift_esc_blocked() {
        let mut t = T::new();
        assert_eq!(t.apply(&[LCTRL, ESC]), [KeyDown(LCTRL)]);
        assert_eq!(t.c.blocked_combos, 1);
        let mut t = T::new();
        assert_eq!(
            t.apply(&[RCTRL, LSHIFT, ESC]),
            [KeyDown(RCTRL), KeyDown(LSHIFT)]
        );
        assert_eq!(t.c.blocked_combos, 1);
    }

    #[test]
    fn esc_alone_shift_esc_and_alt_enter_pass() {
        assert_eq!(T::new().apply(&[ESC]), [KeyDown(ESC)]);
        assert_eq!(
            T::new().apply(&[LSHIFT, ESC]),
            [KeyDown(LSHIFT), KeyDown(ESC)]
        );
        assert_eq!(
            T::new().apply(&[LALT, ENTER]),
            [KeyDown(LALT), KeyDown(ENTER)]
        );
    }

    #[test]
    fn blocked_trigger_stays_off_until_released() {
        let mut t = T::new();
        t.apply(&[LALT]);
        assert_eq!(t.apply(&[LALT, F4]), []);
        assert_eq!(t.apply(&[F4]), [KeyUp(LALT)]);
        assert_eq!(t.apply(&[]), []);
        assert_eq!(t.apply(&[F4]), [KeyDown(F4)]);
    }

    #[test]
    fn alt_after_f4_is_not_a_close() {
        let mut t = T::new();
        assert_eq!(t.apply(&[F4]), [KeyDown(F4)]);
        assert_eq!(t.apply(&[F4, LALT]), [KeyDown(LALT)]);
    }

    #[test]
    fn release_all_latches_held_keys() {
        let mut t = T::new();
        t.apply(&[w()]);
        assert_eq!(t.release_all(), [KeyUp(w())]);
        assert_eq!(t.apply(&[w()]), []);
        assert_eq!(t.apply(&[]), []);
        assert_eq!(t.apply(&[w()]), [KeyDown(w())]);
    }

    #[test]
    fn hold_off_releases_and_latches() {
        let mut t = T::new();
        t.apply(&[w()]);
        assert_eq!(t.hold_off(&[w(), a()]), [KeyUp(w())]);
        assert_eq!(t.apply(&[w(), a()]), []);
        assert_eq!(t.apply(&[w()]), []);
        assert_eq!(t.apply(&[w(), a()]), [KeyDown(a())]);
    }

    #[test]
    fn refused_release_is_retried() {
        let mut t = T::new();
        t.apply(&[w()]);
        let mut full = Actions::new();
        for _ in 0..crate::action::ACTIONS_CAP {
            full.push(KeyDown(a()));
        }
        t.t.apply(&[], &mut full, &mut t.c);
        assert!(t.t.any_held());
        assert_eq!(t.apply(&[]), [KeyUp(w())]);
        t.apply(&[w()]);
        t.t.release_all(&mut full);
        assert!(t.t.any_held());
        assert_eq!(t.release_all(), [KeyUp(w())]);
        assert!(!t.t.any_held());
    }

    #[test]
    fn refused_press_is_not_recorded() {
        let mut t = T::new();
        let mut full = Actions::new();
        for _ in 0..crate::action::ACTIONS_CAP {
            full.push(KeyDown(a()));
        }
        t.t.apply(&[w()], &mut full, &mut t.c);
        assert!(!t.t.any_held());
        assert_eq!(t.apply(&[w()]), [KeyDown(w())]);
    }

    #[test]
    fn reset_forgets_everything() {
        let mut t = T::new();
        t.apply(&[w()]);
        t.release_all();
        t.t.reset();
        assert_eq!(t.apply(&[w()]), [KeyDown(w())]);
    }

    #[test]
    fn sixteen_swapped_for_sixteen_fits() {
        let mut t = T::new();
        let first: Vec<ScanCode> = (0x10..0x20).map(k).collect();
        let second: Vec<ScanCode> = (0x40..0x50).map(k).collect();
        t.apply(&first);
        let out = t.apply(&second);
        assert_eq!(out.len(), 32);
        let ups: Vec<InjectAction> = first.iter().map(|&x| KeyUp(x)).collect();
        let downs: Vec<InjectAction> = second.iter().map(|&x| KeyDown(x)).collect();
        assert_eq!(out[..16], ups[..]);
        assert_eq!(out[16..], downs[..]);
    }
}
