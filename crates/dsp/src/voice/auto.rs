//! The automatic voice profile (spec §8 3b.3): picks Ear, Hand, Table or Far from the phone's
//! sensor events and the speech level, and flags handling spans for extra noise removal.
//!
//! Rules, checked once per frame by [`AutoProfile::update`]:
//! - near and held → Ear;
//! - handheld → Hand;
//! - lying flat and still → Table, also face down (near: a phone at the ear is held, not lying
//!   flat; controller ruling in Task 11);
//! - Table, and the speech level below -45 dBFS for 5 s → Far; Far is left (to Table) only after
//!   2 s of speech above -42 dBFS. A Moving frame pauses both timers.
//!
//! Moving, or no posture yet, keeps the current profile. A change to Ear, Hand or Table needs
//! 2 s of the new condition (the 5 s of quiet speech are Far's own wait), and is applied only
//! on a frame whose VAD is below 0.3, so a word is never cut. A user's choice turns the
//! automatic choice off until the session ends ([`AutoProfile::reset_session`]).
//!
//! Handling and the app's own vibration are spans: while one runs, and for 100 ms after it ends,
//! [`AutoProfile::extra_atten_db`] asks for 10 dB more denoiser attenuation. A span ducks for
//! at most 10 s ([`SPAN_MAX_FRAMES`]), so a lost "end" cannot hold the duck until the session
//! ends.
//!
//! Real-time contract: plain arithmetic on a few fields; no allocation, lock, log or I/O.

use super::profiles::ProfileId;

/// How the phone is lying or held (the phone's posture classes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Posture {
    /// In the hand (small movements).
    Handheld,
    /// Lying still on a surface.
    LyingStill,
    /// Moving (walking, being picked up).
    Moving,
}

/// The latest phone sensor state of the session. `None` / `false` until an event says
/// otherwise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SensorState {
    /// Proximity sensor: `Some(true)` near (at the ear), `Some(false)` far.
    pub near: Option<bool>,
    pub posture: Option<Posture>,
    /// The phone is being handled (a span: start .. end).
    pub handling: bool,
    /// The app's own vibration is running (a span: start .. end).
    pub vibrating: bool,
}

/// Why the automatic profile switched (for the session record). The numeric values are stored
/// in the stats and never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AutoReason {
    /// Near and held: at the ear (Ear).
    NearAndHeld = 0,
    /// Held, not near (Hand).
    Handheld = 1,
    /// Lying flat and still, nothing near (Table).
    LyingStill = 2,
    /// Lying flat and still with something near: face down (Table).
    FaceDown = 3,
    /// Lying flat with quiet speech for 5 s (Far).
    QuietOnTable = 4,
}

impl AutoReason {
    /// The reason with value `v`, if any.
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::NearAndHeld),
            1 => Some(Self::Handheld),
            2 => Some(Self::LyingStill),
            3 => Some(Self::FaceDown),
            4 => Some(Self::QuietOnTable),
            _ => None,
        }
    }

    /// A short name for records (snake case).
    pub fn name(self) -> &'static str {
        match self {
            Self::NearAndHeld => "near_and_held",
            Self::Handheld => "handheld",
            Self::LyingStill => "lying_still",
            Self::FaceDown => "face_down",
            Self::QuietOnTable => "quiet_on_table",
        }
    }
}

/// Frames a new condition must hold before a change (2 s).
pub const HOLD_FRAMES: u64 = 200;
/// Frames of quiet speech on a table before Far (5 s).
pub const FAR_QUIET_FRAMES: u64 = 500;
/// Speech below this level (input RMS over the last second's speech frames) is quiet, dBFS.
pub const QUIET_SPEECH_DBFS: f32 = -45.0;
/// Speech above this level for [`HOLD_FRAMES`] leaves Far (3 dB of hysteresis), dBFS.
pub const LOUD_SPEECH_DBFS: f32 = -42.0;
/// A change is applied only on a frame whose VAD is below this.
pub const SWITCH_VAD: f32 = 0.3;
/// Extra denoiser attenuation during a handling span, dB.
pub const HANDLING_EXTRA_DB: f32 = 10.0;
/// Frames the extra attenuation lasts after a span ends (100 ms).
pub const HANDLING_TAIL_FRAMES: u64 = 10;
/// Longest a handling or vibration span ducks (10 s): a span whose "end" was lost (all three
/// copies, or the app killed mid-span) stops ducking by itself (review M3). Real handling
/// noise comes in short spans; a longer one is better served by the denoiser alone.
pub const SPAN_MAX_FRAMES: u64 = 1_000;

/// Chooses the profile from the sensors. See the module docs.
#[derive(Clone, Debug)]
pub struct AutoProfile {
    /// The automatic choice is on (`VoiceCommand::SetAuto`).
    enabled: bool,
    /// The user chose a profile this session.
    overridden: bool,
    /// The profile in effect.
    current: ProfileId,
    /// The condition that differs from `current`, and since when it holds.
    candidate: Option<(ProfileId, u64)>,
    /// Since when the speech on a table has been quiet.
    quiet_since: Option<u64>,
    /// Since when the speech on a table has been loud (leaving Far).
    loud_since: Option<u64>,
    /// `current` is a Far this chose from quiet speech: it is left only on loud speech.
    far_held: bool,
    /// Last frame of a handling or vibration span that still ducks.
    span_last: Option<u64>,
    /// First frame of the span running now (handling or vibration, overlapping ones as one).
    span_since: Option<u64>,
    /// Why the last automatic switch was made.
    last_reason: Option<AutoReason>,
}

impl Default for AutoProfile {
    fn default() -> Self {
        Self::new()
    }
}

impl AutoProfile {
    /// On, from the Hand profile.
    pub fn new() -> Self {
        Self {
            enabled: true,
            overridden: false,
            current: ProfileId::Hand,
            candidate: None,
            quiet_since: None,
            loud_since: None,
            far_held: false,
            span_last: None,
            span_since: None,
            last_reason: None,
        }
    }

    /// Turns the automatic choice on or off. Turning it on also ends a user override: choosing
    /// "Automático" is the user's choice too.
    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if on {
            self.overridden = false;
        }
    }

    /// The automatic choice is on and not overridden.
    pub fn is_active(&self) -> bool {
        self.enabled && !self.overridden
    }

    /// The profile in effect (the caller applied it some other way, such as the user's choice
    /// or the configuration).
    pub fn set_current(&mut self, id: ProfileId) {
        self.current = id;
        self.far_held = false;
        self.candidate = None;
    }

    /// The profile in effect.
    pub fn current(&self) -> ProfileId {
        self.current
    }

    /// The user chose a profile: no automatic change until [`AutoProfile::reset_session`].
    pub fn user_override(&mut self) {
        self.overridden = true;
    }

    /// Session end: the user override ends, and the timers and spans restart (a Far is no
    /// longer held: the new session must show quiet speech again). On/off and the
    /// current profile are kept.
    pub fn reset_session(&mut self) {
        self.overridden = false;
        self.far_held = false;
        self.candidate = None;
        self.quiet_since = None;
        self.loud_since = None;
        self.span_last = None;
        self.span_since = None;
    }

    /// One frame: `s` the sensor state, `vad` the latest VAD, `speech_rms_dbfs` the input
    /// speech level over the last second (NaN when there was no speech), `now_frames` a frame
    /// counter. Returns the profile to switch to, if any (it is then the current one).
    pub fn update(
        &mut self,
        s: &SensorState,
        vad: f32,
        speech_rms_dbfs: f32,
        now_frames: u64,
    ) -> Option<ProfileId> {
        // A span ducks for at most `SPAN_MAX_FRAMES`: its "end" may never come (review M3).
        if s.handling || s.vibrating {
            let since = *self.span_since.get_or_insert(now_frames);
            if now_frames.saturating_sub(since) < SPAN_MAX_FRAMES {
                self.span_last = Some(now_frames);
            }
        } else {
            self.span_since = None;
        }
        // Lying flat and still is a table, face up or face down (near): a phone at the ear is
        // held, not lying flat. On a table the speech level runs two timers: quiet (below
        // -45 dBFS) to enter Far, loud (above -42 dBFS) to leave it. A second without speech
        // (NaN) neither starts nor ends them; a Moving frame pauses them (this is called once
        // per frame); any other posture clears them.
        match s.posture {
            Some(Posture::LyingStill) => {
                if speech_rms_dbfs.is_finite() {
                    if speech_rms_dbfs < QUIET_SPEECH_DBFS {
                        self.quiet_since.get_or_insert(now_frames);
                    } else {
                        self.quiet_since = None;
                    }
                    if speech_rms_dbfs > LOUD_SPEECH_DBFS {
                        self.loud_since.get_or_insert(now_frames);
                    } else {
                        self.loud_since = None;
                    }
                }
            }
            Some(Posture::Moving) => {
                self.quiet_since = self.quiet_since.map(|t| t.saturating_add(1));
                self.loud_since = self.loud_since.map(|t| t.saturating_add(1));
            }
            Some(Posture::Handheld) | None => {
                self.quiet_since = None;
                self.loud_since = None;
            }
        }
        // Far is left only after `HOLD_FRAMES` of loud speech: the Table candidate starts with
        // the loud time and any frame that is not loud clears it.
        let far = if self.current == ProfileId::Far && self.far_held {
            self.loud_since.is_none()
        } else {
            self.quiet_since
                .is_some_and(|t| now_frames.saturating_sub(t) >= FAR_QUIET_FRAMES)
        };
        let desired = match s.posture {
            Some(Posture::Handheld) if s.near == Some(true) => {
                Some((ProfileId::Ear, AutoReason::NearAndHeld))
            }
            Some(Posture::Handheld) => Some((ProfileId::Hand, AutoReason::Handheld)),
            Some(Posture::LyingStill) if far => Some((ProfileId::Far, AutoReason::QuietOnTable)),
            Some(Posture::LyingStill) if s.near == Some(true) => {
                Some((ProfileId::Table, AutoReason::FaceDown))
            }
            Some(Posture::LyingStill) => Some((ProfileId::Table, AutoReason::LyingStill)),
            Some(Posture::Moving) | None => None,
        };
        let Some((d, reason)) = desired.filter(|&(d, _)| d != self.current) else {
            self.candidate = None;
            return None;
        };
        let since = match self.candidate {
            Some((c, t)) if c == d => t,
            _ => {
                self.candidate = Some((d, now_frames));
                now_frames
            }
        };
        // Far's own wait is the 5 s of quiet speech.
        let hold = if d == ProfileId::Far { 0 } else { HOLD_FRAMES };
        let quiet_now = vad.is_finite() && vad < SWITCH_VAD;
        if self.is_active() && quiet_now && now_frames.saturating_sub(since) >= hold {
            self.current = d;
            self.candidate = None;
            self.last_reason = Some(reason);
            self.far_held = d == ProfileId::Far;
            return Some(d);
        }
        None
    }

    /// Why the last automatic switch was made; `None` before the first one.
    pub fn last_reason(&self) -> Option<AutoReason> {
        self.last_reason
    }

    /// Extra denoiser attenuation for frame `now_frames`, dB: [`HANDLING_EXTRA_DB`] from the
    /// frame a span is seen in [`AutoProfile::update`] until [`HANDLING_TAIL_FRAMES`] frames
    /// after the last one, 0 otherwise.
    pub fn extra_atten_db(&self, now_frames: u64) -> f32 {
        match self.span_last {
            Some(last) if now_frames <= last.saturating_add(HANDLING_TAIL_FRAMES) => {
                HANDLING_EXTRA_DB
            }
            _ => 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAN: f32 = f32::NAN;

    fn state(near: Option<bool>, posture: Option<Posture>) -> SensorState {
        SensorState {
            near,
            posture,
            ..SensorState::default()
        }
    }

    /// Runs `frames` frames from `*now` with `s`, a VAD and a speech level; returns the switches
    /// as (frame, profile).
    fn run(
        a: &mut AutoProfile,
        now: &mut u64,
        frames: u64,
        s: SensorState,
        vad: f32,
        speech: f32,
    ) -> Vec<(u64, ProfileId)> {
        let mut out = Vec::new();
        for _ in 0..frames {
            if let Some(p) = a.update(&s, vad, speech, *now) {
                out.push((*now, p));
            }
            *now += 1;
        }
        out
    }

    #[test]
    fn near_and_still_is_ear() {
        let mut a = AutoProfile::new();
        let mut now = 0;
        let s = state(Some(true), Some(Posture::Handheld));
        assert_eq!(
            run(&mut a, &mut now, 300, s, 0.0, NAN),
            [(HOLD_FRAMES, ProfileId::Ear)]
        );
        assert_eq!(a.current(), ProfileId::Ear);
        assert_eq!(a.last_reason(), Some(AutoReason::NearAndHeld));
        // Near but moving, or near with no posture yet: no change.
        for posture in [Some(Posture::Moving), None] {
            let mut a = AutoProfile::new();
            let mut now = 0;
            let s = state(Some(true), posture);
            assert!(run(&mut a, &mut now, 500, s, 0.0, NAN).is_empty());
            assert_eq!(a.last_reason(), None);
        }
    }

    /// Controller ruling (Task 11): near while lying flat and still is a phone face down on a
    /// table, not one at the ear.
    #[test]
    fn face_down_is_table() {
        let mut a = AutoProfile::new();
        let mut now = 0;
        let s = state(Some(true), Some(Posture::LyingStill));
        assert_eq!(
            run(&mut a, &mut now, 300, s, 0.0, -30.0),
            [(HOLD_FRAMES, ProfileId::Table)]
        );
        assert_eq!(a.last_reason(), Some(AutoReason::FaceDown));
        // Face down and quiet speech: Far, as on its back.
        let start = now;
        assert_eq!(
            run(&mut a, &mut now, 600, s, 0.0, -50.0),
            [(start + FAR_QUIET_FRAMES, ProfileId::Far)]
        );
        assert_eq!(a.last_reason(), Some(AutoReason::QuietOnTable));
        // Picked up to the ear: Ear.
        let start = now;
        let held = state(Some(true), Some(Posture::Handheld));
        assert_eq!(
            run(&mut a, &mut now, 300, held, 0.0, NAN),
            [(start + HOLD_FRAMES, ProfileId::Ear)]
        );
        // Wire values of the reasons are fixed.
        for r in [
            AutoReason::NearAndHeld,
            AutoReason::Handheld,
            AutoReason::LyingStill,
            AutoReason::FaceDown,
            AutoReason::QuietOnTable,
        ] {
            assert_eq!(AutoReason::from_u8(r as u8), Some(r));
        }
        assert_eq!(AutoReason::from_u8(5), None);
    }

    #[test]
    fn handheld_is_hand() {
        let mut a = AutoProfile::new();
        let mut now = 0;
        for near in [Some(false), None] {
            a.set_current(ProfileId::Table);
            let start = now;
            let s = state(near, Some(Posture::Handheld));
            assert_eq!(
                run(&mut a, &mut now, 300, s, 0.1, -30.0),
                [(start + HOLD_FRAMES, ProfileId::Hand)]
            );
        }
    }

    #[test]
    fn lying_far_is_table() {
        for near in [Some(false), None] {
            let mut a = AutoProfile::new();
            let mut now = 0;
            let s = state(near, Some(Posture::LyingStill));
            // Normal speech: Table, and it stays Table.
            assert_eq!(
                run(&mut a, &mut now, 2_000, s, 0.0, -30.0),
                [(HOLD_FRAMES, ProfileId::Table)]
            );
        }
        // Moving keeps the profile it has.
        let mut a = AutoProfile::new();
        let mut now = 0;
        let s = state(Some(false), Some(Posture::Moving));
        assert!(run(&mut a, &mut now, 1_000, s, 0.0, -30.0).is_empty());
    }

    #[test]
    fn table_and_quiet_5_s_is_far() {
        let mut a = AutoProfile::new();
        let mut now = 0;
        let s = state(Some(false), Some(Posture::LyingStill));
        // Quiet speech from the start: Table after 2 s, Far after 5 s.
        let switches = run(&mut a, &mut now, 700, s, 0.0, -50.0);
        assert_eq!(
            switches,
            [
                (HOLD_FRAMES, ProfileId::Table),
                (FAR_QUIET_FRAMES, ProfileId::Far)
            ]
        );
        // Louder speech for 2 s goes back to Table.
        let start = now;
        assert_eq!(
            run(&mut a, &mut now, 300, s, 0.0, -40.0),
            [(start + HOLD_FRAMES, ProfileId::Table)]
        );
        // 4.99 s of quiet speech is not enough; a second without speech (NaN) neither starts
        // nor ends the quiet time.
        let start = now;
        assert!(run(&mut a, &mut now, 399, s, 0.0, -50.0).is_empty());
        assert!(run(&mut a, &mut now, 100, s, 0.0, NAN).is_empty());
        assert_eq!(
            run(&mut a, &mut now, 10, s, 0.0, -50.0),
            [(start + FAR_QUIET_FRAMES, ProfileId::Far)]
        );
        // A loud reading restarts the 5 s.
        let mut a = AutoProfile::new();
        a.set_current(ProfileId::Table);
        let mut now = 0;
        assert!(run(&mut a, &mut now, 450, s, 0.0, -50.0).is_empty());
        assert!(run(&mut a, &mut now, 1, s, 0.0, -44.0).is_empty());
        let start = now;
        assert_eq!(
            run(&mut a, &mut now, 600, s, 0.0, -50.0),
            [(start + FAR_QUIET_FRAMES, ProfileId::Far)]
        );
    }

    /// Review I1: a brief level blip in Far (here -44 dBFS every 8 s, inside the -45/-42
    /// hysteresis band, or one frame above -42) never leaves Far.
    #[test]
    fn far_ignores_brief_level_blips() {
        let mut a = AutoProfile::new();
        let mut now = 0;
        let s = state(Some(false), Some(Posture::LyingStill));
        assert_eq!(
            run(&mut a, &mut now, 600, s, 0.0, -50.0),
            [
                (HOLD_FRAMES, ProfileId::Table),
                (FAR_QUIET_FRAMES, ProfileId::Far)
            ]
        );
        for _ in 0..10 {
            assert!(run(&mut a, &mut now, 1, s, 0.0, -44.0).is_empty());
            assert!(run(&mut a, &mut now, 799, s, 0.0, -50.0).is_empty());
        }
        // Above the exit threshold, but shorter than the hold.
        for _ in 0..5 {
            assert!(run(&mut a, &mut now, HOLD_FRAMES - 1, s, 0.0, -41.0).is_empty());
            assert!(run(&mut a, &mut now, 1, s, 0.0, -50.0).is_empty());
        }
        assert_eq!(a.current(), ProfileId::Far);
    }

    /// Review I1: 2 s of speech above -42 dBFS leaves Far; between -45 and -42 it never does.
    #[test]
    fn far_leaves_on_sustained_loud_speech_only() {
        let mut a = AutoProfile::new();
        let mut now = 0;
        let s = state(Some(false), Some(Posture::LyingStill));
        // Into Far by quiet speech (Table at 2 s, Far at 5 s).
        assert_eq!(run(&mut a, &mut now, 600, s, 0.0, -50.0).len(), 2);
        assert_eq!(a.current(), ProfileId::Far);
        assert!(run(&mut a, &mut now, 1_000, s, 0.0, -43.0).is_empty());
        let start = now;
        assert_eq!(
            run(&mut a, &mut now, 300, s, 0.0, -41.0),
            [(start + HOLD_FRAMES, ProfileId::Table)]
        );
        assert_eq!(a.last_reason(), Some(AutoReason::LyingStill));
        // A second without speech (NaN) neither starts nor ends the loud time.
        assert_eq!(run(&mut a, &mut now, 600, s, 0.0, -50.0).len(), 1);
        assert_eq!(a.current(), ProfileId::Far);
        let start = now;
        assert!(run(&mut a, &mut now, 150, s, 0.0, -41.0).is_empty());
        assert!(run(&mut a, &mut now, 30, s, 0.0, NAN).is_empty());
        assert_eq!(
            run(&mut a, &mut now, 100, s, 0.0, -41.0),
            [(start + HOLD_FRAMES, ProfileId::Table)]
        );
    }

    /// The loud-speech gate holds only a Far that the quiet speech chose: a Far set from
    /// outside (configuration, or the user's choice carried over a session end) follows the
    /// table rule like any other profile.
    #[test]
    fn far_set_from_outside_is_not_held() {
        let s = state(Some(false), Some(Posture::LyingStill));
        for speech in [NAN, -43.0] {
            let mut a = AutoProfile::new();
            a.set_current(ProfileId::Far);
            let mut now = 0;
            assert_eq!(
                run(&mut a, &mut now, 300, s, 0.0, speech),
                [(HOLD_FRAMES, ProfileId::Table)],
                "{speech}"
            );
        }
        let mut a = AutoProfile::new();
        let mut now = 0;
        run(&mut a, &mut now, 600, s, 0.0, -50.0);
        assert_eq!(a.current(), ProfileId::Far);
        a.reset_session();
        let start = now;
        assert_eq!(
            run(&mut a, &mut now, 300, s, 0.0, NAN),
            [(start + HOLD_FRAMES, ProfileId::Table)]
        );
    }

    /// Review I1: a Moving frame pauses the 5 s of quiet speech instead of clearing them, and
    /// does not take the phone out of Far.
    #[test]
    fn moving_blip_pauses_the_quiet_timer() {
        let mut a = AutoProfile::new();
        a.set_current(ProfileId::Table);
        let mut now = 0;
        let s = state(Some(false), Some(Posture::LyingStill));
        let moving = state(Some(false), Some(Posture::Moving));
        assert!(run(&mut a, &mut now, 400, s, 0.0, -50.0).is_empty());
        assert!(run(&mut a, &mut now, 3, moving, 0.0, -50.0).is_empty());
        // 400 + 3 paused + 100 more quiet frames.
        assert_eq!(
            run(&mut a, &mut now, 200, s, 0.0, -50.0),
            [(FAR_QUIET_FRAMES + 3, ProfileId::Far)]
        );
        assert!(run(&mut a, &mut now, 1, moving, 0.0, -50.0).is_empty());
        assert!(run(&mut a, &mut now, 1_000, s, 0.0, -50.0).is_empty());
        assert_eq!(a.current(), ProfileId::Far);
        // Held clears it: back on the table, the 5 s start over.
        let held = state(Some(false), Some(Posture::Handheld));
        assert!(run(&mut a, &mut now, 1, held, 0.0, -50.0).is_empty());
        a.set_current(ProfileId::Table);
        let start = now;
        assert_eq!(
            run(&mut a, &mut now, 600, s, 0.0, -50.0),
            [(start + FAR_QUIET_FRAMES, ProfileId::Far)]
        );
    }

    #[test]
    fn hysteresis_2_s() {
        let mut a = AutoProfile::new();
        let mut now = 0;
        let ear = state(Some(true), Some(Posture::Handheld));
        let hand = state(Some(false), Some(Posture::Handheld));
        // 1.99 s at the ear, then back in the hand: nothing.
        assert!(run(&mut a, &mut now, HOLD_FRAMES - 1, ear, 0.0, NAN).is_empty());
        assert!(run(&mut a, &mut now, 10, hand, 0.0, NAN).is_empty());
        // The condition restarts: 2 s from its new start.
        let start = now;
        assert_eq!(
            run(&mut a, &mut now, 300, ear, 0.0, NAN),
            [(start + HOLD_FRAMES, ProfileId::Ear)]
        );
        // A moving spell in between also restarts it (no condition).
        let start = now;
        assert!(run(&mut a, &mut now, 150, hand, 0.0, NAN).is_empty());
        let moving = state(Some(false), Some(Posture::Moving));
        assert!(run(&mut a, &mut now, 1, moving, 0.0, NAN).is_empty());
        let restart = now;
        assert!(restart - start < HOLD_FRAMES, "would have switched by now");
        assert_eq!(
            run(&mut a, &mut now, 300, hand, 0.0, NAN),
            [(restart + HOLD_FRAMES, ProfileId::Hand)]
        );
    }

    #[test]
    fn never_switches_during_speech() {
        let mut a = AutoProfile::new();
        let mut now = 0;
        let ear = state(Some(true), Some(Posture::Handheld));
        // 10 s of talking (VAD 0.3 and above, or not a number): the switch waits.
        assert!(run(&mut a, &mut now, 500, ear, 0.9, NAN).is_empty());
        assert!(run(&mut a, &mut now, 500, ear, SWITCH_VAD, NAN).is_empty());
        assert!(run(&mut a, &mut now, 10, ear, NAN, NAN).is_empty());
        // The first pause takes it.
        let at = now;
        assert_eq!(
            run(&mut a, &mut now, 5, ear, 0.29, NAN),
            [(at, ProfileId::Ear)]
        );
    }

    #[test]
    fn user_choice_wins_until_session_end() {
        let mut a = AutoProfile::new();
        let mut now = 0;
        let ear = state(Some(true), Some(Posture::Handheld));
        a.user_override();
        a.set_current(ProfileId::Far);
        assert!(!a.is_active());
        assert!(run(&mut a, &mut now, 2_000, ear, 0.0, NAN).is_empty());
        assert_eq!(a.current(), ProfileId::Far);
        // Next session: automatic again.
        a.reset_session();
        let start = now;
        assert_eq!(
            run(&mut a, &mut now, 300, ear, 0.0, NAN),
            [(start + HOLD_FRAMES, ProfileId::Ear)]
        );
        // Turned off: nothing, in this session or the next one.
        a.set_enabled(false);
        let hand = state(Some(false), Some(Posture::Handheld));
        assert!(run(&mut a, &mut now, 500, hand, 0.0, NAN).is_empty());
        a.reset_session();
        assert!(run(&mut a, &mut now, 500, hand, 0.0, NAN).is_empty());
        // Choosing "Automático" again ends an override too.
        a.user_override();
        a.set_enabled(true);
        assert!(a.is_active());
        assert_eq!(
            run(&mut a, &mut now, 5, hand, 0.0, NAN),
            [(now - 5, ProfileId::Hand)],
            "the condition already held 2 s"
        );
    }

    #[test]
    fn handling_adds_10_db_plus_100_ms() {
        for vibrating in [false, true] {
            let mut a = AutoProfile::new();
            let quiet = SensorState::default();
            let span = SensorState {
                handling: !vibrating,
                vibrating,
                ..quiet
            };
            let mut extra = Vec::new();
            for now in 0..200u64 {
                let s = if (50..80).contains(&now) { span } else { quiet };
                a.update(&s, 0.5, NAN, now);
                extra.push(a.extra_atten_db(now));
            }
            // 0 before; 10 dB from the span's first frame to 100 ms after its last one.
            let on: Vec<u64> = (0..200u64).filter(|&n| extra[n as usize] > 0.0).collect();
            assert_eq!(on.first(), Some(&50), "vibrating {vibrating}");
            assert_eq!(on.last(), Some(&(79 + HANDLING_TAIL_FRAMES)));
            assert_eq!(on.len() as u64, 30 + HANDLING_TAIL_FRAMES);
            assert!(on.iter().all(|&n| extra[n as usize] == HANDLING_EXTRA_DB));
            // A session marker ends it.
            a.update(&span, 0.5, NAN, 300);
            a.reset_session();
            assert_eq!(a.extra_atten_db(301), 0.0);
        }
    }

    /// Review M3 (Task 11): a span whose "end" never arrives (all three copies lost) stops
    /// ducking after `SPAN_MAX_FRAMES` (10 s) plus the 100 ms tail; an end and a new start
    /// give a fresh 10 s.
    #[test]
    fn span_without_end_expires_after_10_s() {
        assert_eq!(SPAN_MAX_FRAMES, 1_000);
        for vibrating in [false, true] {
            let mut a = AutoProfile::new();
            let quiet = SensorState::default();
            let span = SensorState {
                handling: !vibrating,
                vibrating,
                ..quiet
            };
            let end = 50 + 3 * SPAN_MAX_FRAMES;
            let mut on = Vec::new();
            for now in 0..end {
                let s = if now >= 50 { span } else { quiet };
                a.update(&s, 0.5, NAN, now);
                if a.extra_atten_db(now) > 0.0 {
                    on.push(now);
                }
            }
            assert_eq!(on.first(), Some(&50), "vibrating {vibrating}");
            assert_eq!(
                on.last(),
                Some(&(50 + SPAN_MAX_FRAMES - 1 + HANDLING_TAIL_FRAMES))
            );
            assert_eq!(on.len() as u64, SPAN_MAX_FRAMES + HANDLING_TAIL_FRAMES);
            // The end arrives late, then a new span: ducked again from its first frame.
            a.update(&quiet, 0.5, NAN, end);
            a.update(&span, 0.5, NAN, end + 1);
            assert_eq!(a.extra_atten_db(end + 1), HANDLING_EXTRA_DB);
            a.update(&span, 0.5, NAN, end + SPAN_MAX_FRAMES);
            assert_eq!(a.extra_atten_db(end + SPAN_MAX_FRAMES), HANDLING_EXTRA_DB);
        }
    }

    /// Handling that ends while the vibration runs (or the reverse) is one span for the bound.
    #[test]
    fn overlapping_spans_share_one_bound() {
        let mut a = AutoProfile::new();
        let both = SensorState {
            handling: true,
            vibrating: true,
            ..SensorState::default()
        };
        let vib = SensorState {
            handling: false,
            ..both
        };
        for now in 0..SPAN_MAX_FRAMES / 2 {
            a.update(&both, 0.5, NAN, now);
        }
        for now in SPAN_MAX_FRAMES / 2..SPAN_MAX_FRAMES + 50 {
            a.update(&vib, 0.5, NAN, now);
        }
        let t = SPAN_MAX_FRAMES + 49;
        assert_eq!(a.extra_atten_db(t), 0.0);
    }
}
