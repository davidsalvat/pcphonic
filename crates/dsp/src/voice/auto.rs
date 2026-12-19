//! The automatic voice profile (spec §8 3b.3): picks Ear, Hand, Table or Far from the phone's
//! sensor events and the speech level, and flags handling spans for extra noise removal.
//!
//! Rules, checked once per frame by [`AutoProfile::update`]:
//! - near, held and a close voice → Ear. The voice becomes close after 0.3 s of speech frames
//!   (VAD ≥ 0.6) at -32 dBFS or more, and stops being close after 1 s of speech frames below
//!   -36 dBFS; it is read only while near and held. Frames that are not speech, and a Moving
//!   frame, keep it; anything else forgets it. A muffled or quiet voice near and held is a
//!   pocket, not an ear (Task 14 device run, D1): Hand;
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
/// A speech reading below this level is a stray breath, tap or noise, not speech from afar: it
/// counts as no speech (device run 2, D4), dBFS.
pub const QUIET_FLOOR_DBFS: f32 = -65.0;
/// Speech above this level for [`HOLD_FRAMES`] leaves Far (3 dB of hysteresis), dBFS.
pub const LOUD_SPEECH_DBFS: f32 = -42.0;
/// A voice at or above this level (the same speech-level meter as [`QUIET_SPEECH_DBFS`]) is
/// heard close: at the ear, dBFS. Ear needs it (Task 14 device run, D1).
///
/// **Provisional, not measured.** It assumes the voice arrives at about -25 dBFS at the ear and
/// is muffled to about -40 dBFS in a pocket; neither figure was measured. The meter reads the
/// phone's input before any PC gain, so the level depends on the mic source (AGC or not) and
/// the phone. The Task 14 re-run measures both positions with both sources and sets this bar
/// from those figures (one per source if they differ). Until then: 13 dB above the quiet bar,
/// about halfway between the two assumed levels.
pub const CLOSE_VOICE_DBFS: f32 = -32.0;
/// A voice below this level is no longer heard close (4 dB of hysteresis), dBFS.
pub const CLOSE_VOICE_EXIT_DBFS: f32 = -36.0;
/// A frame whose VAD is at least this is speech. The speech-level meter (the engine's voice
/// stage) averages the same frames, so the close voice is read on them only: between words the
/// meter's 1 s window ends on the quiet tails of the last word.
pub const SPEECH_VAD: f32 = 0.6;
/// Speech frames at or above [`CLOSE_VOICE_DBFS`] before the voice is heard close (0.3 s of
/// speech: a short word at the ear, while a single loud noise in a pocket is not).
pub const CLOSE_VOICE_FRAMES: u32 = 30;
/// Speech frames below [`CLOSE_VOICE_EXIT_DBFS`] before the voice is no longer heard close
/// (1 s of speech). Leaving the ear is slower than entering it (review M1), so a speaker whose
/// level swings across the band does not flip Ear and Hand.
pub const CLOSE_VOICE_EXIT_FRAMES: u32 = 100;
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
    /// The voice is heard close (at or above [`CLOSE_VOICE_DBFS`], until below
    /// [`CLOSE_VOICE_EXIT_DBFS`]) while the phone is near and held.
    close_voice: bool,
    /// Speech frames in a row on the other side of `close_voice`'s levels.
    close_flip: u32,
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
            close_voice: false,
            close_flip: 0,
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
        self.close_voice = false;
        self.close_flip = 0;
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
        // -45 dBFS) to enter Far, loud (above -42 dBFS) to leave it. A frame without speech (NaN,
        // or a reading below `QUIET_FLOOR_DBFS`) neither starts nor ends them and pauses the quiet
        // one: Far needs 5 s of quiet speech, not one stray reading and silence (D4). A Moving
        // frame pauses both (this is called once per frame); any other posture clears them.
        let speech_rms_dbfs = if speech_rms_dbfs >= QUIET_FLOOR_DBFS {
            speech_rms_dbfs
        } else {
            f32::NAN
        };
        match s.posture {
            Some(Posture::LyingStill) => {
                if !speech_rms_dbfs.is_finite() {
                    self.quiet_since = self.quiet_since.map(|t| t.saturating_add(1));
                }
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
        // A close voice is measured only near and held: there a strong voice is a phone at the
        // ear, a muffled or quiet one a phone in a pocket (Task 14 device run, D1). It turns on
        // after `CLOSE_VOICE_FRAMES` speech frames in a row at or above its entry level, off after
        // `CLOSE_VOICE_EXIT_FRAMES` below its exit level (leaving is slower, review M1); a
        // frame that is not speech counts for neither side, a reading between the levels
        // restarts the count. A Moving frame keeps it (walking at the ear); anything else
        // (far, unknown, lying, no posture) forgets it.
        match (s.near, s.posture) {
            (Some(true), Some(Posture::Handheld)) => {
                if vad >= SPEECH_VAD && speech_rms_dbfs.is_finite() {
                    let other_side = if self.close_voice {
                        speech_rms_dbfs < CLOSE_VOICE_EXIT_DBFS
                    } else {
                        speech_rms_dbfs >= CLOSE_VOICE_DBFS
                    };
                    self.close_flip = if other_side { self.close_flip + 1 } else { 0 };
                    let needed = if self.close_voice {
                        CLOSE_VOICE_EXIT_FRAMES
                    } else {
                        CLOSE_VOICE_FRAMES
                    };
                    if self.close_flip >= needed {
                        self.close_voice = !self.close_voice;
                        self.close_flip = 0;
                    }
                }
            }
            (Some(true), Some(Posture::Moving)) => {}
            _ => {
                self.close_voice = false;
                self.close_flip = 0;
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
            Some(Posture::Handheld) if s.near == Some(true) && self.close_voice => {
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
    /// A voice heard close, at the ear.
    const CLOSE: f32 = -25.0;
    /// A muffled voice, in a pocket.
    const MUFFLED: f32 = -40.0;
    /// VAD of a speech frame (it holds every switch).
    const TALKING: f32 = 0.9;
    /// Frames from the start of [`talk`] to the frame its level is taken (the close voice
    /// flips there, and the Ear or Hand condition starts).
    const TALKED: u64 = CLOSE_VOICE_FRAMES as u64 - 1;
    /// Frames from the start of [`mumble`] to the frame the close voice is lost (the Hand
    /// condition starts there).
    const MUMBLED: u64 = CLOSE_VOICE_EXIT_FRAMES as u64 - 1;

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

    /// [`CLOSE_VOICE_FRAMES`] speech frames at `level` with the phone in `s` (no switch: speech
    /// holds them).
    fn talk(a: &mut AutoProfile, now: &mut u64, s: SensorState, level: f32) {
        let frames = u64::from(CLOSE_VOICE_FRAMES);
        assert!(run(a, now, frames, s, TALKING, level).is_empty());
    }

    /// [`CLOSE_VOICE_EXIT_FRAMES`] speech frames at `level` with the phone in `s` (no switch).
    fn mumble(a: &mut AutoProfile, now: &mut u64, s: SensorState, level: f32) {
        let frames = u64::from(CLOSE_VOICE_EXIT_FRAMES);
        assert!(run(a, now, frames, s, TALKING, level).is_empty());
    }

    /// Review M1: leaving the ear is slower than entering it (1 s of speech below the exit
    /// level against 0.3 s above the entry level), so a speaker whose level swings across the
    /// band does not flip Ear and Hand: 0.9 s soft, then a loud word, again and again, stays
    /// Ear; a full second soft leaves it.
    #[test]
    fn leaving_the_ear_is_slower_than_entering() {
        const { assert!(CLOSE_VOICE_EXIT_FRAMES >= 100) };
        const { assert!(CLOSE_VOICE_EXIT_FRAMES > CLOSE_VOICE_FRAMES) };
        let ear = state(Some(true), Some(Posture::Handheld));
        let mut a = AutoProfile::new();
        let mut now = 0;
        talk(&mut a, &mut now, ear, CLOSE);
        assert_eq!(run(&mut a, &mut now, 300, ear, 0.0, NAN).len(), 1);
        assert_eq!(a.current(), ProfileId::Ear);
        let soft = u64::from(CLOSE_VOICE_EXIT_FRAMES) - 10;
        for _ in 0..20 {
            assert!(run(&mut a, &mut now, soft, ear, TALKING, -38.0).is_empty());
            assert!(run(&mut a, &mut now, 1, ear, TALKING, -30.0).is_empty());
            assert!(run(&mut a, &mut now, 50, ear, 0.0, -38.0).is_empty());
        }
        assert_eq!(a.current(), ProfileId::Ear);
        let start = now;
        mumble(&mut a, &mut now, ear, -38.0);
        assert_eq!(
            run(&mut a, &mut now, 300, ear, 0.0, -38.0),
            [(start + MUMBLED + HOLD_FRAMES, ProfileId::Hand)]
        );
    }

    /// Task 14 device run, D1: walking with the phone in a pocket (proximity near, held and
    /// moving by turns, the voice muffled at about -40 dBFS, and pauses) never reaches Ear,
    /// for minutes, from Hand or from Table.
    #[test]
    fn walking_in_a_pocket_never_reaches_ear() {
        let held = state(Some(true), Some(Posture::Handheld));
        let moving = state(Some(true), Some(Posture::Moving));
        for start in [ProfileId::Hand, ProfileId::Table] {
            let mut a = AutoProfile::new();
            a.set_current(start);
            let mut now = 0;
            let mut switches = Vec::new();
            // 160 s of 4 s turns: 2 s talking held, 1 s pause held, 1 s moving; every fourth
            // turn without speech at all.
            for k in 0..40 {
                let speech = if k % 4 == 3 { NAN } else { MUFFLED };
                let vad = if speech.is_nan() { 0.0 } else { TALKING };
                switches.extend(run(&mut a, &mut now, 200, held, vad, speech));
                switches.extend(run(&mut a, &mut now, 100, held, 0.0, speech));
                switches.extend(run(&mut a, &mut now, 100, moving, vad, speech));
            }
            assert!(
                switches.iter().all(|&(_, p)| p != ProfileId::Ear),
                "{start:?}: {switches:?}"
            );
            assert_eq!(a.current(), ProfileId::Hand, "{start:?}");
        }
    }

    /// Task 14 device run, D1: at the ear the voice arrives strong (assumed -25 dBFS): near, held
    /// and a close voice is Ear. The close voice is kept through pauses and a moving spell, and
    /// a voice that turns muffled or quiet (below -36 dBFS) leaves Ear for Hand.
    #[test]
    fn close_voice_at_the_ear_is_ear() {
        let mut a = AutoProfile::new();
        let mut now = 0;
        let ear = state(Some(true), Some(Posture::Handheld));
        talk(&mut a, &mut now, ear, CLOSE);
        assert_eq!(
            run(&mut a, &mut now, 300, ear, 0.0, CLOSE),
            [(TALKED + HOLD_FRAMES, ProfileId::Ear)]
        );
        assert_eq!(a.last_reason(), Some(AutoReason::NearAndHeld));
        // Pauses at the ear (the 1 s meter then ends on the quiet tail of the last word, or
        // reads nothing), and a moving spell: still Ear.
        assert!(run(&mut a, &mut now, 100, ear, 0.0, -60.0).is_empty());
        assert!(run(&mut a, &mut now, 2_000, ear, 0.0, NAN).is_empty());
        let moving = state(Some(true), Some(Posture::Moving));
        assert!(run(&mut a, &mut now, 100, moving, TALKING, MUFFLED).is_empty());
        assert!(run(&mut a, &mut now, 1_000, ear, 0.0, NAN).is_empty());
        // Talking muffled: Hand, 2 s after the close voice is lost.
        let start = now;
        mumble(&mut a, &mut now, ear, MUFFLED);
        assert_eq!(
            run(&mut a, &mut now, 300, ear, 0.0, MUFFLED),
            [(start + MUMBLED + HOLD_FRAMES, ProfileId::Hand)]
        );
        assert_eq!(a.last_reason(), Some(AutoReason::Handheld));
    }

    /// The close voice has 4 dB of hysteresis (in at -32 dBFS, out below -36 dBFS) and needs
    /// `CLOSE_VOICE_FRAMES` speech frames in a row: one frame short, or a reading in between,
    /// changes nothing.
    #[test]
    fn close_voice_has_hysteresis() {
        const { assert!(CLOSE_VOICE_DBFS >= QUIET_SPEECH_DBFS + 10.0) };
        const { assert!(CLOSE_VOICE_EXIT_DBFS < CLOSE_VOICE_DBFS) };
        let ear = state(Some(true), Some(Posture::Handheld));
        let short = u64::from(CLOSE_VOICE_FRAMES) - 1;
        let mut a = AutoProfile::new();
        let mut now = 0;
        // Between the two levels: not close enough.
        assert!(run(&mut a, &mut now, 1_000, ear, TALKING, -34.0).is_empty());
        assert!(run(&mut a, &mut now, 300, ear, 0.0, -34.0).is_empty());
        // One speech frame short, then a reading in between: the count starts over.
        assert!(run(&mut a, &mut now, short, ear, TALKING, CLOSE_VOICE_DBFS).is_empty());
        assert!(run(&mut a, &mut now, 1, ear, TALKING, -34.0).is_empty());
        assert!(run(&mut a, &mut now, short, ear, TALKING, CLOSE_VOICE_DBFS).is_empty());
        assert!(run(&mut a, &mut now, 300, ear, 0.0, CLOSE_VOICE_DBFS).is_empty());
        // Frames that are not speech count for neither side: they pause the count.
        assert!(run(&mut a, &mut now, 50, ear, 0.5, CLOSE_VOICE_DBFS).is_empty());
        let start = now;
        assert!(run(&mut a, &mut now, 1, ear, TALKING, CLOSE_VOICE_DBFS).is_empty());
        assert_eq!(
            run(&mut a, &mut now, 300, ear, 0.0, CLOSE_VOICE_DBFS),
            [(start + HOLD_FRAMES, ProfileId::Ear)]
        );
        // In Ear, the band in between, and the exit level itself, keep it.
        assert!(run(&mut a, &mut now, 1_000, ear, TALKING, -34.0).is_empty());
        assert!(run(&mut a, &mut now, 1_000, ear, TALKING, CLOSE_VOICE_EXIT_DBFS).is_empty());
        assert!(run(&mut a, &mut now, 300, ear, 0.0, CLOSE_VOICE_EXIT_DBFS).is_empty());
        let start = now;
        mumble(&mut a, &mut now, ear, -36.5);
        assert_eq!(
            run(&mut a, &mut now, 300, ear, 0.0, -36.5),
            [(start + MUMBLED + HOLD_FRAMES, ProfileId::Hand)]
        );
    }

    /// The close voice belongs to the time at the ear: away from it (far, unknown, or lying on
    /// a table) it is forgotten, so a phone moved from the ear into a pocket needs a close
    /// voice again.
    #[test]
    fn close_voice_is_forgotten_away_from_the_ear() {
        let ear = state(Some(true), Some(Posture::Handheld));
        let away = [
            state(Some(false), Some(Posture::Handheld)),
            state(None, Some(Posture::Handheld)),
            state(Some(true), Some(Posture::LyingStill)),
            state(Some(true), None),
        ];
        for s in away {
            let mut a = AutoProfile::new();
            let mut now = 0;
            talk(&mut a, &mut now, ear, CLOSE);
            assert_eq!(run(&mut a, &mut now, 300, ear, 0.0, NAN).len(), 1);
            assert_eq!(a.current(), ProfileId::Ear);
            run(&mut a, &mut now, 1, s, 0.0, NAN);
            // Back near and held (the pocket), with no speech: Hand, never Ear.
            let out = run(&mut a, &mut now, 1_000, ear, 0.0, NAN);
            assert_eq!(out.len(), 1, "{s:?}: {out:?}");
            assert_eq!(a.current(), ProfileId::Hand, "{s:?}");
        }
        // A session marker forgets it too.
        let mut a = AutoProfile::new();
        let mut now = 0;
        talk(&mut a, &mut now, ear, CLOSE);
        a.reset_session();
        assert!(run(&mut a, &mut now, 1_000, ear, 0.0, NAN).is_empty());
    }

    #[test]
    fn near_and_still_is_ear() {
        let mut a = AutoProfile::new();
        let mut now = 0;
        let s = state(Some(true), Some(Posture::Handheld));
        talk(&mut a, &mut now, s, CLOSE);
        assert_eq!(
            run(&mut a, &mut now, 300, s, 0.0, NAN),
            [(TALKED + HOLD_FRAMES, ProfileId::Ear)]
        );
        assert_eq!(a.current(), ProfileId::Ear);
        assert_eq!(a.last_reason(), Some(AutoReason::NearAndHeld));
        // Near but moving, or near with no posture yet: no change.
        for posture in [Some(Posture::Moving), None] {
            let mut a = AutoProfile::new();
            let mut now = 0;
            let s = state(Some(true), posture);
            talk(&mut a, &mut now, s, CLOSE);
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
        // Picked up to the ear, talking: Ear.
        let start = now;
        let held = state(Some(true), Some(Posture::Handheld));
        talk(&mut a, &mut now, held, CLOSE);
        assert_eq!(
            run(&mut a, &mut now, 300, held, 0.0, NAN),
            [(start + TALKED + HOLD_FRAMES, ProfileId::Ear)]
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
    fn silence_after_a_stray_quiet_reading_stays_table() {
        // Device run 2 (D4): a phone left on the table in silence went to Far 5 s after one
        // stray reading (a breath or a tap, -70 dBFS) followed by seconds without speech.
        let mut a = AutoProfile::new();
        a.set_current(ProfileId::Table);
        let mut now = 0;
        let s = state(Some(false), Some(Posture::LyingStill));
        assert!(run(&mut a, &mut now, 100, s, 0.0, -70.0).is_empty());
        assert!(run(&mut a, &mut now, 3_000, s, 0.0, NAN).is_empty());
        // A reading below the noise floor is not speech from afar, even held for long.
        assert!(run(&mut a, &mut now, 1_000, s, 0.0, QUIET_FLOOR_DBFS - 1.0).is_empty());
        // One second of quiet speech and long silence: still Table.
        assert!(run(&mut a, &mut now, 100, s, 0.0, -50.0).is_empty());
        assert!(run(&mut a, &mut now, 3_000, s, 0.0, NAN).is_empty());
        assert_eq!(a.current(), ProfileId::Table);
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
        // nor ends the quiet time, and it does not count towards it (device run 2, D4).
        let start = now;
        assert!(run(&mut a, &mut now, 399, s, 0.0, -50.0).is_empty());
        assert!(run(&mut a, &mut now, 100, s, 0.0, NAN).is_empty());
        assert_eq!(
            run(&mut a, &mut now, 110, s, 0.0, -50.0),
            [(start + FAR_QUIET_FRAMES + 100, ProfileId::Far)]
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
        talk(&mut a, &mut now, ear, CLOSE);
        assert!(run(&mut a, &mut now, HOLD_FRAMES - 1, ear, 0.0, NAN).is_empty());
        assert!(run(&mut a, &mut now, 10, hand, 0.0, NAN).is_empty());
        // The condition restarts: 2 s from its new start.
        let start = now;
        talk(&mut a, &mut now, ear, CLOSE);
        assert_eq!(
            run(&mut a, &mut now, 300, ear, 0.0, NAN),
            [(start + TALKED + HOLD_FRAMES, ProfileId::Ear)]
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
        assert!(run(&mut a, &mut now, 500, ear, 0.9, CLOSE).is_empty());
        assert!(run(&mut a, &mut now, 500, ear, SWITCH_VAD, CLOSE).is_empty());
        assert!(run(&mut a, &mut now, 10, ear, NAN, CLOSE).is_empty());
        // The first pause takes it.
        let at = now;
        assert_eq!(
            run(&mut a, &mut now, 5, ear, 0.29, CLOSE),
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
        talk(&mut a, &mut now, ear, CLOSE);
        assert_eq!(
            run(&mut a, &mut now, 300, ear, 0.0, NAN),
            [(start + TALKED + HOLD_FRAMES, ProfileId::Ear)]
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
