//! The PC-side input gate (spec §6.4, §6.5): every state from the phone passes the dead-man,
//! grant, order, age and foreground checks before a tracker turns it into actions.

use crate::action::Actions;
use crate::keys::{KeyCounters, KeyTracker};
use crate::mask::InputMask;
use crate::mouse::{MouseCounters, MouseRights, MouseTracker};
use crate::pad::{PadCounters, PadTracker};
use crate::seq::SeqTracker;
use crate::state::{GamepadState, KeyState, MouseState};
use crate::target::{ClientRect, Foreground, TargetWindow};

/// A state older than this (by its own timestamp) is dropped.
pub const STALE_AFTER_US: u64 = 200_000;
/// With anything held, no fresh state for longer than this releases everything.
pub const DEADMAN_AFTER_US: u64 = 300_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateConfig {
    /// Let the gamepad Guide button through (it opens the system overlay).
    pub allow_guide: bool,
}

/// What the gate dropped, blocked or released. Counts only, never contents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateStats {
    pub dropped_out_of_order: u32,
    pub dropped_stale: u32,
    pub dropped_not_granted: u32,
    pub dropped_not_in_front: u32,
    pub dropped_outside: u32,
    pub dropped_other_controller: u32,
    pub blocked_combos: u32,
    pub blocked_win: u32,
    pub guide_filtered: u32,
    pub deadman_releases: u32,
    pub focus_releases: u32,
    pub grant_releases: u32,
    pub actions_overflow: u32,
}

/// Which tracker a state feeds.
#[derive(Clone, Copy)]
enum Stream<'a> {
    Keys(&'a KeyState),
    Mouse(&'a MouseState),
    Pad(&'a GamepadState),
}

/// Turns the phone's input states into safe actions. Every method appends to `out` (the
/// caller clears it) and none allocates, locks, logs or reads a clock.
#[derive(Clone, Debug)]
pub struct InputGate {
    cfg: GateConfig,
    grant: InputMask,
    key_seq: SeqTracker,
    mouse_seq: SeqTracker,
    pad_seq: SeqTracker,
    keys: KeyTracker,
    mouse: MouseTracker,
    pad: PadTracker,
    key_counters: KeyCounters,
    mouse_counters: MouseCounters,
    pad_counters: PadCounters,
    last_accepted_us: Option<u64>,
    in_front: bool,
    stats: GateStats,
}

impl InputGate {
    pub fn new(cfg: GateConfig, grant: InputMask) -> Self {
        Self {
            cfg,
            grant,
            key_seq: SeqTracker::default(),
            mouse_seq: SeqTracker::default(),
            pad_seq: SeqTracker::default(),
            keys: KeyTracker::default(),
            mouse: MouseTracker::default(),
            pad: PadTracker::default(),
            key_counters: KeyCounters::default(),
            mouse_counters: MouseCounters::default(),
            pad_counters: PadCounters::default(),
            last_accepted_us: None,
            in_front: false,
            stats: GateStats::default(),
        }
    }

    pub fn on_keys<F: Foreground>(
        &mut self,
        s: &KeyState,
        now_us: u64,
        fg: &mut F,
        out: &mut Actions,
    ) {
        self.on_state(Stream::Keys(s), now_us, fg, out);
    }

    pub fn on_mouse<F: Foreground>(
        &mut self,
        s: &MouseState,
        now_us: u64,
        fg: &mut F,
        out: &mut Actions,
    ) {
        self.on_state(Stream::Mouse(s), now_us, fg, out);
    }

    pub fn on_gamepad<F: Foreground>(
        &mut self,
        s: &GamepadState,
        now_us: u64,
        fg: &mut F,
        out: &mut Actions,
    ) {
        self.on_state(Stream::Pad(s), now_us, fg, out);
    }

    /// Called at least every 50 ms during a session with input: the dead-man, then, while
    /// anything is held, the foreground check.
    pub fn tick<F: Foreground>(&mut self, now_us: u64, fg: &mut F, out: &mut Actions) {
        self.deadman(now_us, out);
        if self.anything_held() {
            match usable(fg.query()) {
                None => {
                    if self.release_everything(out) {
                        self.stats.focus_releases = self.stats.focus_releases.saturating_add(1);
                    }
                    self.in_front = false;
                }
                Some(_) => self.in_front = true,
            }
        }
        self.count_overflow(out);
    }

    /// Changes the grant. Kinds taken away are released at once; widening emits nothing.
    pub fn set_grant(&mut self, grant: InputMask, out: &mut Actions) {
        let removed = grant.removed_from(self.grant);
        self.grant = grant;
        let before = emitted(out);
        if removed.contains(InputMask::KEYBOARD_MOUSE) {
            self.keys.release_all(out);
            self.mouse.release_all(out);
        }
        if removed.contains(InputMask::TOUCH) {
            self.mouse.release_all(out);
        }
        if removed.contains(InputMask::GAMEPAD) {
            self.pad.release_all(out);
        }
        if emitted(out) > before {
            self.stats.grant_releases = self.stats.grant_releases.saturating_add(1);
        }
        self.count_overflow(out);
    }

    /// The shared window lost the foreground (from the app's foreground-change hook).
    pub fn focus_lost(&mut self, out: &mut Actions) {
        if self.release_everything(out) {
            self.stats.focus_releases = self.stats.focus_releases.saturating_add(1);
        }
        self.in_front = false;
        self.count_overflow(out);
    }

    /// Releases everything and forgets the session; the grant becomes `NONE` until the next
    /// session calls `set_grant`. Stats are kept.
    pub fn end_session(&mut self, out: &mut Actions) {
        self.release_everything(out);
        self.keys.reset();
        self.mouse.reset();
        self.pad.reset();
        self.key_seq.reset();
        self.mouse_seq.reset();
        self.pad_seq.reset();
        self.last_accepted_us = None;
        self.in_front = false;
        self.grant = InputMask::NONE;
        self.count_overflow(out);
    }

    pub fn grant(&self) -> InputMask {
        self.grant
    }

    /// Whether the shared window was in front the last time the gate looked.
    pub fn in_front(&self) -> bool {
        self.in_front
    }

    /// Whether any key, mouse button or gamepad input is injected right now.
    pub fn anything_held(&self) -> bool {
        self.keys.any_held() || self.mouse.any_held() || self.pad.any_held()
    }

    pub fn stats(&self) -> GateStats {
        let mut s = self.stats;
        s.blocked_combos = self.key_counters.blocked_combos;
        s.blocked_win = self.key_counters.blocked_win;
        s.dropped_not_granted = s
            .dropped_not_granted
            .saturating_add(self.mouse_counters.dropped_not_granted);
        s.dropped_outside = self.mouse_counters.dropped_outside;
        s.guide_filtered = self.pad_counters.guide_filtered;
        s
    }

    fn on_state<F: Foreground>(
        &mut self,
        s: Stream<'_>,
        now_us: u64,
        fg: &mut F,
        out: &mut Actions,
    ) {
        self.deadman(now_us, out);
        if self.admit(s, now_us) {
            self.deliver(s, now_us, fg, out);
        }
        self.count_overflow(out);
    }

    /// Steps 2–4: grant, controller, order, age. Returns whether the state goes on.
    fn admit(&mut self, s: Stream<'_>, now_us: u64) -> bool {
        let granted = match s {
            Stream::Keys(_) => self.grant.contains(InputMask::KEYBOARD_MOUSE),
            Stream::Mouse(_) => MouseRights::from_mask(self.grant).is_some(),
            Stream::Pad(_) => self.grant.contains(InputMask::GAMEPAD),
        };
        if !granted {
            self.stats.dropped_not_granted = self.stats.dropped_not_granted.saturating_add(1);
            // Motion made while the mouse was not granted is consumed, never replayed.
            if let Stream::Mouse(m) = s {
                self.mouse.rebase(m);
            }
            return false;
        }
        if let Stream::Pad(p) = s
            && p.controller != 0
        {
            self.stats.dropped_other_controller =
                self.stats.dropped_other_controller.saturating_add(1);
            return false;
        }

        let (in_order, time_us) = match s {
            Stream::Keys(k) => (self.key_seq.accept(k.seq), k.time_us),
            Stream::Mouse(m) => (self.mouse_seq.accept(m.seq), m.time_us),
            Stream::Pad(p) => (self.pad_seq.accept(p.seq), p.time_us),
        };
        if !in_order {
            self.stats.dropped_out_of_order = self.stats.dropped_out_of_order.saturating_add(1);
            return false;
        }

        // A timestamp in the future counts as age 0.
        if now_us.saturating_sub(time_us) > STALE_AFTER_US {
            self.stats.dropped_stale = self.stats.dropped_stale.saturating_add(1);
            if let Stream::Mouse(m) = s {
                self.mouse.rebase(m);
            }
            return false;
        }
        true
    }

    /// Steps 5–7: the state is fresh; inject it if the shared window is in front.
    fn deliver<F: Foreground>(
        &mut self,
        s: Stream<'_>,
        now_us: u64,
        fg: &mut F,
        out: &mut Actions,
    ) {
        self.last_accepted_us = Some(now_us);

        let Some((client, cursor_inside)) = usable(fg.query()) else {
            let before = emitted(out);
            match s {
                Stream::Keys(k) => self.keys.hold_off(k.keys(), out),
                _ => self.keys.release_all(out),
            }
            match s {
                Stream::Mouse(m) => self.mouse.hold_off(m, out),
                _ => self.mouse.release_all(out),
            }
            match s {
                Stream::Pad(p) => self.pad.hold_off(&p.pad, out),
                _ => self.pad.release_all(out),
            }
            if emitted(out) > before {
                self.stats.focus_releases = self.stats.focus_releases.saturating_add(1);
            }
            self.stats.dropped_not_in_front = self.stats.dropped_not_in_front.saturating_add(1);
            self.in_front = false;
            return;
        };

        self.in_front = true;
        match s {
            Stream::Keys(k) => self.keys.apply(k.keys(), out, &mut self.key_counters),
            Stream::Mouse(m) => {
                if let Some(rights) = MouseRights::from_mask(self.grant) {
                    self.mouse.apply(
                        m,
                        rights,
                        client,
                        cursor_inside,
                        out,
                        &mut self.mouse_counters,
                    );
                }
            }
            Stream::Pad(p) => {
                self.pad
                    .apply(&p.pad, self.cfg.allow_guide, out, &mut self.pad_counters);
            }
        }
    }

    /// Step 1: with anything held and nothing fresh for too long, release everything.
    fn deadman(&mut self, now_us: u64, out: &mut Actions) {
        if self.anything_held()
            && self
                .last_accepted_us
                .is_some_and(|t| now_us.saturating_sub(t) > DEADMAN_AFTER_US)
        {
            self.release_everything(out);
            self.stats.deadman_releases = self.stats.deadman_releases.saturating_add(1);
        }
    }

    /// Keys, mouse, pad, in that order. Returns whether anything was emitted (or refused).
    fn release_everything(&mut self, out: &mut Actions) -> bool {
        let before = emitted(out);
        self.keys.release_all(out);
        self.mouse.release_all(out);
        self.pad.release_all(out);
        emitted(out) > before
    }

    fn count_overflow(&mut self, out: &mut Actions) {
        let refused = out.take_refused();
        self.stats.actions_overflow = self.stats.actions_overflow.saturating_add(refused);
    }
}

/// Actions stored plus pushes refused, so "something was released" holds even when full.
fn emitted(out: &Actions) -> usize {
    out.len() + out.refused() as usize
}

/// The client area and cursor flag when the window is in front with a non-empty client area.
fn usable(w: TargetWindow) -> Option<(ClientRect, bool)> {
    match w {
        TargetWindow::InFront {
            client,
            cursor_inside,
        } if !client.is_empty() => Some((client, cursor_inside)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::InjectAction::*;
    use crate::action::MouseButton::*;
    use crate::action::{ACTIONS_CAP, InjectAction};
    use crate::scancode::ScanCode;
    use crate::state::PadReport;
    use crate::state::{mouse_button, pad_button};
    use crate::target::ClientRect;

    const RECT: ClientRect = ClientRect {
        left: 100,
        top: 50,
        width: 1920,
        height: 1080,
    };
    const FRONT: TargetWindow = TargetWindow::InFront {
        client: RECT,
        cursor_inside: true,
    };
    const KM: InputMask = InputMask::KEYBOARD_MOUSE;

    struct FakeFg {
        now: TargetWindow,
        calls: u32,
    }

    impl Foreground for FakeFg {
        fn query(&mut self) -> TargetWindow {
            self.calls += 1;
            self.now
        }
    }

    fn k(raw: u16) -> ScanCode {
        ScanCode::from_raw(raw).unwrap()
    }
    fn w() -> ScanCode {
        k(0x0011)
    }
    fn r() -> ScanCode {
        k(0x0013)
    }

    /// A gate plus its fake window and per-stream sequence counters.
    struct H {
        g: InputGate,
        fg: FakeFg,
        kseq: u32,
        mseq: u32,
        pseq: u32,
    }

    impl H {
        fn new(grant: InputMask) -> Self {
            Self {
                g: InputGate::new(GateConfig::default(), grant),
                fg: FakeFg {
                    now: FRONT,
                    calls: 0,
                },
                kseq: 0,
                mseq: 0,
                pseq: 0,
            }
        }
        fn keys_at(&mut self, keys: &[ScanCode], time_us: u64, now_us: u64) -> Vec<InjectAction> {
            self.kseq += 1;
            let s = KeyState::new(self.kseq, time_us, keys).unwrap();
            let mut out = Actions::new();
            self.g.on_keys(&s, now_us, &mut self.fg, &mut out);
            out.as_slice().to_vec()
        }
        fn keys(&mut self, keys: &[ScanCode], now_us: u64) -> Vec<InjectAction> {
            self.keys_at(keys, now_us, now_us)
        }
        fn mouse_at(&mut self, mut s: MouseState, now_us: u64) -> Vec<InjectAction> {
            self.mseq += 1;
            s.seq = self.mseq;
            let mut out = Actions::new();
            self.g.on_mouse(&s, now_us, &mut self.fg, &mut out);
            out.as_slice().to_vec()
        }
        fn mouse(&mut self, buttons: u8, now_us: u64) -> Vec<InjectAction> {
            self.mouse_at(
                MouseState {
                    time_us: now_us,
                    buttons,
                    abs_x: 32768,
                    abs_y: 32768,
                    ..MouseState::default()
                },
                now_us,
            )
        }
        fn pad(&mut self, buttons: u16, controller: u8, now_us: u64) -> Vec<InjectAction> {
            self.pseq += 1;
            let s = GamepadState {
                seq: self.pseq,
                time_us: now_us,
                controller,
                pad: PadReport {
                    buttons,
                    ..PadReport::NEUTRAL
                },
            };
            let mut out = Actions::new();
            self.g.on_gamepad(&s, now_us, &mut self.fg, &mut out);
            out.as_slice().to_vec()
        }
        fn tick(&mut self, now_us: u64) -> Vec<InjectAction> {
            let mut out = Actions::new();
            self.g.tick(now_us, &mut self.fg, &mut out);
            out.as_slice().to_vec()
        }
        fn set_grant(&mut self, m: InputMask) -> Vec<InjectAction> {
            let mut out = Actions::new();
            self.g.set_grant(m, &mut out);
            out.as_slice().to_vec()
        }
    }

    fn pad_a() -> PadReport {
        PadReport {
            buttons: pad_button::A,
            ..PadReport::NEUTRAL
        }
    }

    #[test]
    fn stale_boundary_is_200_ms() {
        let mut h = H::new(KM);
        assert_eq!(h.keys_at(&[w()], 1_000_000, 1_200_000), [KeyDown(w())]);
        assert_eq!(h.keys_at(&[], 1_000_000, 1_200_001), []);
        assert_eq!(h.g.stats().dropped_stale, 1);
        assert!(h.g.anything_held());
    }

    #[test]
    fn future_timestamp_is_fresh() {
        let mut h = H::new(KM);
        assert_eq!(h.keys_at(&[w()], 5_000_000 + 1_000, 1_000), [KeyDown(w())]);
    }

    #[test]
    fn duplicate_and_old_seq_dropped() {
        let mut h = H::new(KM);
        let send = |h: &mut H, seq: u32, keys: &[ScanCode]| {
            let s = KeyState::new(seq, 0, keys).unwrap();
            let mut out = Actions::new();
            h.g.on_keys(&s, 0, &mut h.fg, &mut out);
            out.as_slice().to_vec()
        };
        assert_eq!(send(&mut h, 5, &[w()]), [KeyDown(w())]);
        assert_eq!(send(&mut h, 5, &[]), []);
        assert_eq!(send(&mut h, 4, &[]), []);
        assert_eq!(h.g.stats().dropped_out_of_order, 2);
        assert_eq!(send(&mut h, 6, &[]), [KeyUp(w())]);
    }

    #[test]
    fn streams_have_their_own_seq() {
        let mut h = H::new(KM);
        h.kseq = 8;
        assert_eq!(h.keys(&[w()], 0), [KeyDown(w())]);
        assert_eq!(h.mseq, 0);
        assert!(!h.mouse(mouse_button::LEFT, 0).is_empty());
        assert_eq!(h.g.stats().dropped_out_of_order, 0);
    }

    #[test]
    fn deadman_boundary_is_300_ms() {
        let mut h = H::new(KM);
        h.keys(&[w()], 0);
        assert_eq!(h.tick(300_000), []);
        assert_eq!(h.tick(300_001), [KeyUp(w())]);
        assert_eq!(h.g.stats().deadman_releases, 1);
        assert_eq!(h.keys(&[w()], 300_002), []);
    }

    #[test]
    fn deadman_checked_on_event_without_tick() {
        let mut h = H::new(KM);
        h.mouse(mouse_button::LEFT, 0);
        let out = h.mouse(mouse_button::LEFT, 400_000);
        assert_eq!(out.first(), Some(&MouseButtonUp(Left)));
        assert!(!out.iter().any(|a| matches!(a, MouseButtonDown(_))));
    }

    #[test]
    fn deadman_ignores_idle_gate() {
        let mut h = H::new(KM);
        assert_eq!(h.tick(10_000_000), []);
        assert_eq!(h.g.stats().deadman_releases, 0);
        assert_eq!(h.fg.calls, 0);
    }

    #[test]
    fn not_in_front_releases_everything_and_injects_nothing() {
        let mut h = H::new(InputMask::ALL);
        h.keys(&[w()], 0);
        h.mouse(mouse_button::LEFT, 0);
        h.pad(pad_button::A, 0, 0);
        h.fg.now = TargetWindow::NotInFront;
        let out = h.keys(&[w(), r()], 10);
        assert!(out.contains(&KeyUp(w())));
        assert!(out.contains(&MouseButtonUp(Left)));
        assert!(out.contains(&Pad(PadReport::NEUTRAL)));
        assert!(!out.iter().any(|a| matches!(a, KeyDown(_))));
        assert_eq!(h.g.stats().dropped_not_in_front, 1);
        assert_eq!(h.g.stats().focus_releases, 1);
        assert!(!h.g.in_front());
    }

    #[test]
    fn held_key_is_not_replayed_after_focus_returns() {
        let mut h = H::new(KM);
        assert_eq!(h.keys(&[w()], 0), [KeyDown(w())]);
        h.fg.now = TargetWindow::NotInFront;
        assert_eq!(h.keys(&[w()], 10), [KeyUp(w())]);
        h.fg.now = FRONT;
        assert_eq!(h.keys(&[w()], 20), []);
        assert!(h.g.in_front());
        assert_eq!(h.keys(&[], 30), []);
        assert_eq!(h.keys(&[w()], 40), [KeyDown(w())]);
    }

    #[test]
    fn zero_size_client_rect_counts_as_not_in_front() {
        let mut h = H::new(KM);
        h.fg.now = TargetWindow::InFront {
            client: ClientRect {
                width: 0,
                height: 0,
                ..RECT
            },
            cursor_inside: true,
        };
        assert_eq!(h.keys(&[w()], 0), []);
        assert_eq!(h.g.stats().dropped_not_in_front, 1);
    }

    #[test]
    fn tick_polls_foreground_only_while_holding() {
        let mut h = H::new(KM);
        h.keys(&[w()], 0);
        let calls = h.fg.calls;
        h.fg.now = TargetWindow::NotInFront;
        assert_eq!(h.tick(10_000), [KeyUp(w())]);
        assert_eq!(h.fg.calls, calls + 1);
        assert_eq!(h.tick(20_000), []);
        assert_eq!(h.fg.calls, calls + 1);
    }

    #[test]
    fn focus_lost_releases_all() {
        let mut h = H::new(InputMask::ALL);
        h.keys(&[w()], 0);
        h.pad(pad_button::A, 0, 0);
        let mut out = Actions::new();
        h.g.focus_lost(&mut out);
        assert_eq!(out.as_slice(), [KeyUp(w()), Pad(PadReport::NEUTRAL)]);
        assert_eq!(h.g.stats().focus_releases, 1);
    }

    #[test]
    fn ungranted_kinds_never_pass() {
        let mut h = H::new(InputMask::GAMEPAD);
        assert_eq!(h.keys(&[w()], 0), []);
        assert_eq!(h.mouse(mouse_button::LEFT, 0), []);
        assert_eq!(h.g.stats().dropped_not_granted, 2);

        let mut h = H::new(InputMask::NONE);
        assert_eq!(h.pad(pad_button::A, 0, 0), []);

        let mut h = H::new(InputMask::TOUCH);
        assert_eq!(h.keys(&[w()], 0), []);
        assert_eq!(
            h.mouse(mouse_button::LEFT, 0),
            [MouseMoveTo { x: 1060, y: 590 }, MouseButtonDown(Left)]
        );
    }

    #[test]
    fn narrowing_grant_releases_that_kind_only() {
        let mut h = H::new(InputMask::ALL);
        h.keys(&[w()], 0);
        h.mouse(mouse_button::LEFT, 0);
        h.pad(pad_button::A, 0, 0);
        assert_eq!(
            h.set_grant(InputMask::GAMEPAD.union(InputMask::TOUCH)),
            [KeyUp(w()), MouseButtonUp(Left)]
        );
        assert_eq!(h.g.stats().grant_releases, 1);
        assert_eq!(h.set_grant(InputMask::TOUCH), [Pad(PadReport::NEUTRAL)]);
        assert_eq!(h.set_grant(InputMask::ALL), []);
        assert_eq!(h.g.grant(), InputMask::ALL);
    }

    #[test]
    fn local_override_is_grant_none() {
        let mut h = H::new(KM);
        h.keys(&[w()], 0);
        assert_eq!(h.set_grant(InputMask::NONE), [KeyUp(w())]);
        assert_eq!(h.keys(&[w()], 10), []);
        assert_eq!(h.g.stats().dropped_not_granted, 1);
    }

    #[test]
    fn other_controller_dropped() {
        let mut h = H::new(InputMask::GAMEPAD);
        assert_eq!(h.pad(pad_button::A, 1, 0), []);
        assert_eq!(h.g.stats().dropped_other_controller, 1);
        assert_eq!(h.pad(pad_button::A, 0, 0), [Pad(pad_a())]);
    }

    #[test]
    fn end_session_releases_and_resets() {
        let mut h = H::new(KM);
        h.kseq = 100;
        h.keys(&[w()], 0);
        let mut out = Actions::new();
        h.g.end_session(&mut out);
        assert_eq!(out.as_slice(), [KeyUp(w())]);
        assert_eq!(h.g.grant(), InputMask::NONE);
        assert!(!h.g.anything_held());
        h.set_grant(KM);
        let s = KeyState::new(0, 10, &[w()]).unwrap();
        let mut out = Actions::new();
        h.g.on_keys(&s, 10, &mut h.fg, &mut out);
        assert_eq!(out.as_slice(), [KeyDown(w())]);
    }

    #[test]
    fn skewed_clock_drops_everything() {
        let mut h = H::new(KM);
        let mut now = 1_000_000;
        for _ in 0..50 {
            assert_eq!(h.keys_at(&[w()], now - 250_000, now), []);
            assert_eq!(h.tick(now + 1_000), []);
            now += 20_000;
        }
        assert_eq!(h.g.stats().dropped_stale, 50);
        assert!(!h.g.anything_held());
    }

    #[test]
    fn stale_mouse_motion_is_not_replayed() {
        let mut h = H::new(KM);
        let base = MouseState {
            abs_x: 32768,
            abs_y: 32768,
            ..MouseState::default()
        };
        let now = 1_000_000;
        h.mouse_at(
            MouseState {
                time_us: now,
                ..base
            },
            now,
        );
        for i in 1..=10 {
            let s = MouseState {
                time_us: now - 300_000,
                rel_x_total: i * 100,
                ..base
            };
            assert_eq!(h.mouse_at(s, now + 1), []);
        }
        let s = MouseState {
            time_us: now + 2,
            rel_x_total: 1004,
            ..base
        };
        assert_eq!(h.mouse_at(s, now + 2), [MouseMoveBy { dx: 4, dy: 0 }]);
    }

    #[test]
    fn worst_case_fits_in_one_batch() {
        let mut h = H::new(InputMask::ALL);
        let first: Vec<ScanCode> = (0x10..0x20).map(k).collect();
        let second: Vec<ScanCode> = (0x40..0x50).map(k).collect();
        h.keys(&first, 0);
        h.mouse(mouse_button::KNOWN, 0);
        h.pad(pad_button::A, 0, 0);
        let out = h.keys(&second, 400_000);
        assert_eq!(out.len(), 38);
        assert_eq!(h.g.stats().actions_overflow, 0);
        assert_eq!(h.g.stats().deadman_releases, 1);
    }

    #[test]
    fn ungranted_mouse_motion_is_not_replayed() {
        let mut h = H::new(KM);
        let base = MouseState {
            abs_x: 32768,
            abs_y: 32768,
            ..MouseState::default()
        };
        h.mouse_at(MouseState { time_us: 0, ..base }, 0);
        h.set_grant(InputMask::GAMEPAD);
        let s = MouseState {
            time_us: 10,
            rel_x_total: 50_000,
            wheel_total: 1200,
            ..base
        };
        assert_eq!(h.mouse_at(s, 10), []);
        h.set_grant(KM);
        let s = MouseState {
            time_us: 20,
            rel_x_total: 50_003,
            wheel_total: 1200,
            ..base
        };
        // The narrowing released the mouse, so the position is sent again; the motion is not.
        assert_eq!(
            h.mouse_at(s, 20),
            [
                MouseMoveTo { x: 1060, y: 590 },
                MouseMoveBy { dx: 3, dy: 0 }
            ]
        );
    }

    #[test]
    fn caller_not_clearing_out_cannot_strand_keys() {
        let mut h = H::new(KM);
        let first: Vec<ScanCode> = (0x10..0x20).map(k).collect();
        let second: Vec<ScanCode> = (0x40..0x50).map(k).collect();
        let mut out = Actions::new();
        for (i, keys) in [&first[..], &second[..], &[][..]].into_iter().enumerate() {
            let s = KeyState::new(i as u32 + 1, 0, keys).unwrap();
            h.g.on_keys(&s, 0, &mut h.fg, &mut out);
        }
        assert!(h.g.stats().actions_overflow > 0);
        assert!(h.g.anything_held());
        let mut out = Actions::new();
        h.g.focus_lost(&mut out);
        assert!(!h.g.anything_held());
        assert!(!out.is_empty());
    }

    #[test]
    fn overflow_is_counted() {
        let mut h = H::new(KM);
        let s = KeyState::new(1, 0, &[w()]).unwrap();
        let mut out = Actions::new();
        for _ in 0..ACTIONS_CAP {
            out.push(MouseWheel { delta: 1 });
        }
        h.g.on_keys(&s, 0, &mut h.fg, &mut out);
        assert_eq!(h.g.stats().actions_overflow, 1);
    }
}
