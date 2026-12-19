//! The whole PC voice chain (§5): the blocks of this module in their fixed order, the profiles,
//! the compare switch ("Original") and the commands that change them while audio flows.
//!
//! Per 480-sample frame, in this order:
//! 1. finite guard (NaN/inf → 0, counted; anything else clamped to [-1, 1]) and input meter;
//! 2. 4th-order high-pass;
//! 3. leveler gain ([`Leveler::apply`]) and its peak guard;
//! 4. [`DenoiseMix`] (RNNoise always runs, for its VAD), with the speech level while the speaker
//!    is heard (`SPEECH_ATTEN_DB`, plus the same extra attenuation as the floor);
//! 5. leveler measurement on the post-denoiser signal with that VAD, passed only for frames
//!    12 dB above the tracked noise floor (the fallback energy gate, see `NoiseFloor`);
//! 6. EQ: low shelf, mud cut, presence, air;
//! 7. de-esser; 8. compressor;
//! 9. compare crossfade between the chain and Original ([`DenoiseMix::dry`]: the delay-matched
//!    signal after the gain), 10 ms linear, equal gain;
//! 10. look-ahead limiter (the ceiling, in every mode); 11. K-weighted meter of the output.
//!
//! Commands take effect at the next frame boundary: only the last command of each kind since
//! the previous frame counts. A profile change ramps the filter coefficients and the denoiser
//! attenuation over 20 ms; Original and the denoiser switch crossfade over 10 ms.
//!
//! Real-time contract: after [`VoiceChain::new`] and [`VoiceChain::warm_up`] (on the processing
//! thread), [`VoiceChain::process`], [`VoiceChain::command`], [`VoiceChain::set_stage_bypass`],
//! [`VoiceChain::set_extra_atten_db`] and [`VoiceChain::reset_session`] allocate nothing, take no
//! lock, log nothing and do no I/O. A profile change lowers the leveler's maximum by a ramp
//! (see [`Leveler::set_max_db`]).

use super::biquad::{Biquad, Coeffs, Hpf4};
use super::compressor::Compressor;
use super::deesser::DeEsser;
use super::denoise::{DenoiseMix, DenoiseMode, Denoiser, RnnDenoiser, SPEECH_ATTEN_DB};
use super::floor::NoiseFloor;
use super::leveler::Leveler;
use super::limiter::{LOOKAHEAD, Limiter};
use super::meter::{InputLevel, KMeter, input_level};
use super::profiles::{AIR_HZ, LOW_SHELF_HZ, MUD_Q, PRESENCE_Q, ProfileId, VoiceProfile, profile};
use super::{FRAME, db_to_lin};

/// Coefficient and attenuation ramps of a profile change (20 ms), samples.
const PROFILE_RAMP: u32 = 960;
/// Length of the compare crossfade (10 ms), samples.
const XFADE: u32 = 480;
/// Frames of low-level noise that [`VoiceChain::warm_up`] runs through every stage.
const WARM_UP_FRAMES: u64 = 12;
/// The leveler's energy gate: a frame counts when it is this far above the noise floor
/// (12 dB, power).
const FLOOR_MARGIN: f64 = 15.848_931_924_611_133;

/// How a chain starts. `less_delay` is fixed for the chain's life (it changes the delay).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VoiceConfig {
    pub profile: ProfileId,
    /// "Menos retraso": RNNoise runs for its VAD only and its audio is not used.
    pub less_delay: bool,
    /// Denoiser on (clean mode only).
    pub denoise: bool,
}

/// A change while audio flows, applied at the next frame boundary.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VoiceCommand {
    SetProfile(ProfileId),
    /// `true` = "Original" (the compare switch).
    SetBypass(bool),
    SetDenoise(bool),
    /// The automatic profile on or off. Handled by the voice stage (`pcphonic-engine`), which
    /// owns the [`super::AutoProfile`]; the chain ignores it.
    SetAuto(bool),
}

/// Per-stage bypass, for tests and Advanced. Takes effect at once, without a crossfade.
#[derive(Clone, Copy, Debug, Default)]
pub struct StageBypass {
    pub hpf: bool,
    pub eq: bool,
    pub deesser: bool,
    pub compressor: bool,
}

/// What one frame did. Every value is finite (levels are floored, never NaN or -inf).
#[derive(Clone, Copy, Debug, Default)]
pub struct ChainReport {
    /// Pre-chain level of the frame (after the finite guard).
    pub input: InputLevel,
    /// RNNoise's voice-activity probability for the frame (0 to 1).
    pub vad: f32,
    /// Leveler gain after the frame, dB.
    pub gain_db: f32,
    /// Largest de-esser, compressor and limiter reductions in the frame, dB (>= 0).
    pub deesser_gr_db: f32,
    pub comp_gr_db: f32,
    pub limiter_gr_db: f32,
    /// Short-term (3 s) loudness of the output, LUFS (floored at -120).
    pub out_short_term_lufs: f32,
    /// Original is selected (the crossfade may still be running).
    pub bypassed: bool,
    /// Non-finite input samples replaced by 0 in this frame.
    pub non_finite: u32,
}

/// The four EQ sections of a profile: low shelf, mud cut, presence, air.
fn eq_coeffs(p: &VoiceProfile) -> [Coeffs; 4] {
    [
        Coeffs::low_shelf(f64::from(LOW_SHELF_HZ), f64::from(p.low_shelf_db)),
        Coeffs::peaking(f64::from(p.mud_hz), f64::from(MUD_Q), f64::from(p.mud_db)),
        Coeffs::peaking(
            f64::from(p.presence_hz),
            f64::from(PRESENCE_Q),
            f64::from(p.presence_db),
        ),
        Coeffs::high_shelf(f64::from(AIR_HZ), f64::from(p.air_db)),
    ]
}

/// A profile whose numbers are all usable: a non-finite gain is 0 dB, a frequency is kept
/// between 10 Hz and 20 kHz (a non-finite one falls back to the Hand profile's).
fn sanitized(p: VoiceProfile) -> VoiceProfile {
    let hand = profile(ProfileId::Hand);
    let gain = |v: f32| if v.is_finite() { v } else { 0.0 };
    let freq = |v: f32, fallback: f32| {
        if v.is_finite() {
            v.clamp(10.0, 20_000.0)
        } else {
            fallback
        }
    };
    VoiceProfile {
        hpf_hz: freq(p.hpf_hz, hand.hpf_hz),
        low_shelf_db: gain(p.low_shelf_db),
        mud_hz: freq(p.mud_hz, hand.mud_hz),
        mud_db: gain(p.mud_db),
        presence_hz: freq(p.presence_hz, hand.presence_hz),
        presence_db: gain(p.presence_db),
        air_db: gain(p.air_db),
        denoise_atten_db: gain(p.denoise_atten_db),
        leveler_max_db: gain(p.leveler_max_db),
        deesser_max_db: gain(p.deesser_max_db),
    }
}

/// The PC voice chain. No allocation after [`VoiceChain::new`] and [`VoiceChain::warm_up`].
pub struct VoiceChain<D: Denoiser = RnnDenoiser> {
    profile_id: ProfileId,
    values: VoiceProfile,
    less_delay: bool,
    denoise_on: bool,
    hpf: Hpf4,
    eq: [Biquad; 4],
    leveler: Leveler,
    denoise: DenoiseMix<D>,
    deesser: DeEsser,
    compressor: Compressor,
    limiter: Limiter,
    out_meter: KMeter,
    stages: StageBypass,
    /// Original selected.
    bypass: bool,
    /// Compare crossfade position, 0 (chain) ..= [`XFADE`] (Original).
    xfade: u32,
    pending_profile: Option<ProfileId>,
    pending_bypass: Option<bool>,
    pending_denoise: Option<bool>,
    /// Extra denoiser attenuation on top of the profile's (handling spans), dB.
    extra_atten_db: f32,
    /// The attenuation last given to the denoiser, dB (see [`VoiceChain::sync_atten`]).
    atten_db: f32,
    floor: NoiseFloor,
    /// The extra attenuation last added to the denoiser's speech level, dB.
    speech_extra_db: f32,
}

impl VoiceChain<RnnDenoiser> {
    /// A chain with RNNoise and the built-in profile of `cfg`.
    pub fn new(cfg: VoiceConfig) -> Self {
        Self::with_denoiser(cfg, RnnDenoiser::new())
    }

    /// A chain with RNNoise and the numbers `p` in place of `cfg.profile`'s (tests). A later
    /// [`VoiceCommand::SetProfile`] switches to a built-in profile.
    pub fn with_profile_values(cfg: VoiceConfig, p: VoiceProfile) -> Self {
        Self::build(cfg, RnnDenoiser::new(), p)
    }
}

impl<D: Denoiser> VoiceChain<D> {
    /// A chain around `denoiser` with the built-in profile of `cfg`.
    pub fn with_denoiser(cfg: VoiceConfig, denoiser: D) -> Self {
        Self::build(cfg, denoiser, profile(cfg.profile))
    }

    fn build(cfg: VoiceConfig, denoiser: D, p: VoiceProfile) -> Self {
        let p = sanitized(p);
        let mode = if cfg.less_delay {
            DenoiseMode::LessDelay
        } else {
            DenoiseMode::Clean
        };
        let mut denoise = DenoiseMix::new(denoiser, mode, p.denoise_atten_db);
        if !cfg.denoise {
            denoise.set_enabled(false);
            // Start at the end of the crossfade, not 10 ms into it.
            denoise.reset();
        }
        Self {
            profile_id: cfg.profile,
            values: p,
            less_delay: cfg.less_delay,
            denoise_on: cfg.denoise,
            hpf: Hpf4::new(f64::from(p.hpf_hz)),
            eq: eq_coeffs(&p).map(Biquad::new),
            leveler: Leveler::new(p.leveler_max_db),
            denoise,
            deesser: DeEsser::new(p.deesser_max_db),
            compressor: Compressor::new(),
            limiter: Limiter::new(),
            out_meter: KMeter::new(),
            stages: StageBypass::default(),
            bypass: false,
            xfade: 0,
            pending_profile: None,
            pending_bypass: None,
            pending_denoise: None,
            extra_atten_db: 0.0,
            atten_db: p.denoise_atten_db,
            floor: NoiseFloor::new(FLOOR_MARGIN),
            speech_extra_db: 0.0,
        }
    }

    /// Per-thread setup: call it on the processing thread before audio flows. Runs the
    /// denoiser's warm-up and [`WARM_UP_FRAMES`] frames of low-level noise through every stage,
    /// then [`VoiceChain::reset_session`] and the leveler back to its +12 dB start. Pending
    /// commands are kept.
    pub fn warm_up(&mut self) {
        self.denoise.warm_up();
        let mut seed: u32 = 0x2545_F491;
        let mut report = ChainReport::default();
        for _ in 0..WARM_UP_FRAMES {
            let mut buf = [0.0f32; FRAME];
            for s in buf.iter_mut() {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                // About -60 dBFS of white noise.
                *s = 1e-3 * (seed as f32 / u32::MAX as f32 * 2.0 - 1.0);
            }
            self.process_frame(&mut buf, &mut report);
        }
        self.leveler = Leveler::new(self.values.leveler_max_db);
        self.reset_session();
    }

    /// Queues `c` for the next frame boundary. Of several commands of one kind before a frame,
    /// the last one wins.
    pub fn command(&mut self, c: VoiceCommand) {
        match c {
            VoiceCommand::SetProfile(id) => self.pending_profile = Some(id),
            VoiceCommand::SetBypass(on) => self.pending_bypass = Some(on),
            VoiceCommand::SetDenoise(on) => self.pending_denoise = Some(on),
            VoiceCommand::SetAuto(_) => {}
        }
    }

    /// Bypasses single stages (tests and Advanced), at once.
    pub fn set_stage_bypass(&mut self, b: StageBypass) {
        self.stages = b;
    }

    /// Session marker: every stateful stage forgets its audio history, ramps and crossfades
    /// finish at once, and the leveler's window restarts. The leveler gain is kept.
    pub fn reset_session(&mut self) {
        self.hpf.reset();
        for b in &mut self.eq {
            b.reset();
        }
        self.leveler.clear_window();
        self.denoise.reset();
        self.deesser.reset();
        self.compressor.reset();
        self.limiter.reset();
        self.out_meter.clear();
        self.floor.clear();
        self.xfade = if self.bypass { XFADE } else { 0 };
    }

    /// Fixed delay of the output, samples: 528 in clean mode (denoiser 480 + limiter 48), 48
    /// in less-delay mode. The filters' group delay is not included.
    pub fn latency_samples(&self) -> usize {
        self.denoise.latency() + LOOKAHEAD
    }

    /// The configuration in effect (commands are applied at frame boundaries).
    pub fn config(&self) -> VoiceConfig {
        VoiceConfig {
            profile: self.profile_id,
            less_delay: self.less_delay,
            denoise: self.denoise_on,
        }
    }

    /// Original is selected.
    pub fn bypass(&self) -> bool {
        self.bypass
    }

    /// Extra denoiser attenuation on top of the profile's, dB (handling spans: 10 dB, spec §8
    /// 3b.3). Takes effect at once, ramped over 20 ms like a profile change; setting the value
    /// it already has does nothing, so it can be called every frame. A non-finite or negative
    /// value counts as 0.
    pub fn set_extra_atten_db(&mut self, db: f32) {
        self.extra_atten_db = if db.is_finite() { db.max(0.0) } else { 0.0 };
        self.sync_atten();
    }

    /// The denoiser attenuation the chain is at or ramping to, dB: the profile's, plus the
    /// extra, plus how far the leveler's gain still is above a lowered maximum.
    pub fn denoise_atten_db(&self) -> f32 {
        self.atten_db
    }

    /// Gives the denoiser its attenuation when it changed. While the leveler's gain comes down
    /// to a lowered maximum (-10 dB/s), the excess is added: the dry path (the room floor) then
    /// goes straight to the level the new profile settles at and stays there, instead of
    /// swelling with the new profile's smaller attenuation for the second the gain takes.
    fn sync_atten(&mut self) {
        let excess = (self.leveler.gain_db() - self.leveler.max_db()).max(0.0);
        let extra = self.extra_atten_db + excess;
        let db = self.values.denoise_atten_db + extra;
        if db != self.atten_db {
            self.atten_db = db;
            self.denoise.set_atten_db(db);
        }
        if extra != self.speech_extra_db {
            self.speech_extra_db = extra;
            self.denoise.set_speech_atten_db(SPEECH_ATTEN_DB + extra);
        }
    }

    /// Processes one frame in place and fills `report`.
    pub fn process(&mut self, buf: &mut [f32; FRAME], report: &mut ChainReport) {
        self.apply_pending();
        self.process_frame(buf, report);
    }

    fn apply_pending(&mut self) {
        if let Some(id) = self.pending_profile.take() {
            self.profile_id = id;
            self.set_profile_values(profile(id));
        }
        if let Some(on) = self.pending_bypass.take() {
            self.bypass = on;
        }
        if let Some(on) = self.pending_denoise.take() {
            self.denoise_on = on;
            self.denoise.set_enabled(on);
        }
    }

    /// Ramps every profile-dependent stage to `p` (arithmetic only, no allocation).
    fn set_profile_values(&mut self, p: VoiceProfile) {
        let p = sanitized(p);
        self.values = p;
        self.hpf.ramp_to(f64::from(p.hpf_hz), PROFILE_RAMP);
        for (b, c) in self.eq.iter_mut().zip(eq_coeffs(&p)) {
            b.ramp_to(c, PROFILE_RAMP);
        }
        self.leveler.set_max_db(p.leveler_max_db);
        self.sync_atten();
        self.deesser.set_max_db(p.deesser_max_db);
    }

    fn process_frame(&mut self, buf: &mut [f32; FRAME], report: &mut ChainReport) {
        // 1. Finite guard: a NaN or inf would latch in the filters' and meters' state for good.
        let mut non_finite = 0u32;
        for s in buf.iter_mut() {
            if s.is_finite() {
                *s = s.clamp(-1.0, 1.0);
            } else {
                *s = 0.0;
                non_finite += 1;
            }
        }
        report.non_finite = non_finite;
        report.input = input_level(buf);

        // 2. High-pass.
        if !self.stages.hpf {
            self.hpf.process_block(buf);
        }

        // 3. Leveler gain and peak guard.
        self.leveler.apply(buf);
        // The dry path carries this gain: keep its floor where the profile puts it.
        self.sync_atten();
        let applied = db_to_lin(self.leveler.gain_db());
        let peak = buf.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        self.leveler.peak_guard(peak);

        // 4-5. Denoiser (VAD in every mode) and the leveler's measurement. The leveler gets
        // the VAD only for frames clearly above the noise floor (the fallback energy gate).
        let vad = self.denoise.process_at_gain(buf, applied);
        let ms = buf
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum::<f64>()
            / FRAME as f64;
        // In clean mode the post-denoiser frame is one frame old, so it is referred with a gain one
        // frame newer: off by at most one frame of slew (<= 0.12 dB, 1 dB after a guard drop),
        // negligible against the 12 dB margin.
        let above_floor = self.floor.push(ms / f64::from(applied * applied));
        self.leveler
            .measure(buf, if above_floor { vad } else { 0.0 });

        // 6. EQ.
        if !self.stages.eq {
            for b in &mut self.eq {
                b.process_block(buf);
            }
        }

        // 7-8. Dynamics.
        report.deesser_gr_db = if self.stages.deesser {
            0.0
        } else {
            self.deesser.process(buf)
        };
        report.comp_gr_db = if self.stages.compressor {
            0.0
        } else {
            self.compressor.process(buf)
        };

        // 9. Compare crossfade (linear, equal gain) with Original.
        let dry = self.denoise.dry();
        if self.bypass || self.xfade > 0 {
            for (s, &d) in buf.iter_mut().zip(dry) {
                if self.bypass && self.xfade < XFADE {
                    self.xfade += 1;
                } else if !self.bypass && self.xfade > 0 {
                    self.xfade -= 1;
                }
                *s = if self.xfade == XFADE {
                    d
                } else {
                    let k = self.xfade as f32 / XFADE as f32;
                    *s + k * (d - *s)
                };
            }
        }

        // 10. Limiter: the ceiling, in every mode.
        report.limiter_gr_db = self.limiter.process(buf);

        // 11. Output meter.
        self.out_meter.push(buf);
        report.out_short_term_lufs = self.out_meter.short_term_lufs();
        report.vad = vad;
        report.gain_db = self.leveler.gain_db();
        report.bypassed = self.bypass;
    }
}

/// `f32` on [-1, 1] to `i16`: rounds and saturates. Returns how many samples saturated (a NaN
/// counts and becomes 0). Converts `min(x.len(), out.len())` samples.
pub fn to_i16(x: &[f32], out: &mut [i16]) -> u32 {
    let mut saturated = 0u32;
    for (o, &s) in out.iter_mut().zip(x) {
        let v = (s * 32_768.0).round();
        *o = if v.is_nan() {
            saturated += 1;
            0
        } else if v > 32_767.0 {
            saturated += 1;
            i16::MAX
        } else if v < -32_768.0 {
            saturated += 1;
            i16::MIN
        } else {
            v as i16
        };
    }
    saturated
}

/// `i16` to `f32` on [-1, 1). Converts `min(x.len(), out.len())` samples.
pub fn from_i16(x: &[i16], out: &mut [f32]) {
    for (o, &s) in out.iter_mut().zip(x) {
        *o = f32::from(s) / 32_768.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A denoiser that returns its input one frame late (the real one's delay) with a fixed
    /// VAD.
    struct Fake {
        vad: f32,
        last: [f32; FRAME],
    }

    impl Denoiser for Fake {
        fn process(&mut self, out: &mut [f32; FRAME], input: &[f32; FRAME]) -> f32 {
            *out = self.last;
            self.last = *input;
            self.vad
        }
        fn reset(&mut self) {
            self.last = [0.0; FRAME];
        }
    }

    fn fake_chain(vad: f32) -> VoiceChain<Fake> {
        let mut c = VoiceChain::with_denoiser(
            VoiceConfig {
                profile: ProfileId::Hand,
                less_delay: false,
                denoise: true,
            },
            Fake {
                vad,
                last: [0.0; FRAME],
            },
        );
        c.warm_up();
        c
    }

    /// Deterministic white noise frame, RMS about `rms`.
    fn noise(seed: &mut u64, rms: f32) -> [f32; FRAME] {
        let mut f = [0.0f32; FRAME];
        for s in &mut f {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            let u = (*seed >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0;
            *s = u * rms * 3f32.sqrt();
        }
        f
    }

    #[test]
    fn latency_is_528_or_48() {
        let mut cfg = VoiceConfig {
            profile: ProfileId::Hand,
            less_delay: false,
            denoise: true,
        };
        assert_eq!(VoiceChain::new(cfg).latency_samples(), 528);
        cfg.less_delay = true;
        assert_eq!(VoiceChain::new(cfg).latency_samples(), 48);
    }

    #[test]
    fn non_finite_input_is_replaced_and_counted() {
        let mut c = fake_chain(0.0);
        let mut report = ChainReport::default();
        let mut buf = [0.1f32; FRAME];
        buf[3] = f32::NAN;
        buf[7] = f32::INFINITY;
        buf[9] = f32::NEG_INFINITY;
        c.process(&mut buf, &mut report);
        assert_eq!(report.non_finite, 3);
        assert!(buf.iter().all(|s| s.is_finite()));
        // Nothing latched: a few frames later the output is a clean, finite signal again.
        let mut seed = 7u64;
        for _ in 0..50 {
            let mut f = noise(&mut seed, 0.01);
            c.process(&mut f, &mut report);
            assert!(f.iter().all(|s| s.is_finite()));
            assert_eq!(report.non_finite, 0);
        }
        assert!(report.out_short_term_lufs > -120.0);
        assert!(report.gain_db.is_finite() && report.out_short_term_lufs.is_finite());
    }

    /// The fallback energy gate (§5 step 4, "cost if wrong"): a VAD that fires on stationary
    /// noise must not make the leveler raise the noise.
    #[test]
    fn stationary_noise_does_not_count_even_with_speech_vad() {
        let mut c = fake_chain(1.0);
        let mut report = ChainReport::default();
        let mut seed = 11u64;
        for _ in 0..1_000 {
            let mut f = noise(&mut seed, db_to_lin_f(-50.0));
            c.process(&mut f, &mut report);
        }
        assert_eq!(report.gain_db, 12.0);
    }

    /// The same VAD on a signal with pauses (speech-like): the leveler does move.
    #[test]
    fn bursts_with_pauses_count() {
        let mut c = fake_chain(1.0);
        let mut report = ChainReport::default();
        let mut seed = 11u64;
        for k in 0..1_000 {
            // Speech-like: 300 ms bursts, 100 ms pauses with a quiet room underneath.
            let rms = db_to_lin_f(if k % 40 < 30 { -50.0 } else { -80.0 });
            let mut f = noise(&mut seed, rms);
            c.process(&mut f, &mut report);
        }
        assert!(report.gain_db > 20.0, "gain {}", report.gain_db);
    }

    fn db_to_lin_f(db: f32) -> f32 {
        db_to_lin(db)
    }

    #[test]
    fn last_command_of_each_kind_wins_at_the_frame_boundary() {
        let mut c = fake_chain(0.0);
        for _ in 0..3 {
            c.command(VoiceCommand::SetProfile(ProfileId::Ear));
            c.command(VoiceCommand::SetProfile(ProfileId::Table));
            c.command(VoiceCommand::SetBypass(true));
            c.command(VoiceCommand::SetBypass(false));
            c.command(VoiceCommand::SetDenoise(false));
        }
        // Not applied before the next frame.
        assert_eq!(c.config().profile, ProfileId::Hand);
        assert!(c.config().denoise);
        let mut report = ChainReport::default();
        c.process(&mut [0.0; FRAME], &mut report);
        assert_eq!(c.config().profile, ProfileId::Table);
        assert!(!c.config().denoise);
        assert!(!c.bypass() && !report.bypassed);
    }

    #[test]
    fn reset_session_keeps_the_gain() {
        let mut c = fake_chain(1.0);
        let mut report = ChainReport::default();
        let mut seed = 3u64;
        for k in 0..300 {
            let rms = if k % 40 < 30 { 0.003 } else { 0.0 };
            let mut f = noise(&mut seed, rms);
            c.process(&mut f, &mut report);
        }
        let g = report.gain_db;
        assert_ne!(g, 12.0);
        c.reset_session();
        c.process(&mut [0.0; FRAME], &mut report);
        assert_eq!(report.gain_db, g);
        assert_eq!(report.out_short_term_lufs, -120.0);
    }

    /// Handling spans (spec §8 3b.3): the extra attenuation lowers the denoiser's dry path by
    /// 10 dB more than the profile's, ramped over 20 ms, and goes back the same way. With the
    /// fake denoiser (wet = the delayed dry) the clean output is `(1 + a) x`, so the ratio to
    /// a chain without the extra is `(1 + a) / (1 + a_profile)`.
    #[test]
    fn extra_attenuation_stacks_on_the_profile_and_ramps() {
        let mut plain = fake_chain(0.0);
        let mut ducked = fake_chain(0.0);
        let dynamics_off = StageBypass {
            deesser: true,
            compressor: true,
            ..StageBypass::default()
        };
        plain.set_stage_bypass(dynamics_off);
        ducked.set_stage_bypass(dynamics_off);
        let a_profile = db_to_lin(-25.0);
        let a_extra = db_to_lin(-35.0);
        let mut ratios = Vec::new();
        let mut outs = (Vec::new(), Vec::new());
        let mut report = ChainReport::default();
        for k in 0..60 {
            if k == 20 {
                ducked.set_extra_atten_db(10.0);
            }
            if k == 40 {
                ducked.set_extra_atten_db(0.0);
            }
            // Repeating the value changes nothing (the stage calls it every frame).
            if k > 20 {
                ducked.set_extra_atten_db(if k < 40 { 10.0 } else { 0.0 });
            }
            let mut f = [0.0f32; FRAME];
            for (i, s) in f.iter_mut().enumerate() {
                let t = (k * FRAME + i) as f32 / 48_000.0;
                *s = 0.01 * (2.0 * std::f32::consts::PI * 1_000.0 * t).sin();
            }
            let mut g = f;
            plain.process(&mut f, &mut report);
            ducked.process(&mut g, &mut report);
            // Sample ratios where the output is well away from 0.
            for (x, y) in f.iter().zip(&g) {
                ratios.push(if x.abs() > 1e-3 { Some(y / x) } else { None });
            }
            outs.0.extend_from_slice(&f);
            outs.1.extend_from_slice(&g);
        }
        let duck = (1.0 + a_extra) / (1.0 + a_profile);
        let at = |frame: usize| ratios[frame * FRAME..(frame + 1) * FRAME].iter().flatten();
        // Before: identical. 20 ms after the change (plus the limiter's delay): the full duck.
        assert!(at(19).all(|r| (r - 1.0).abs() < 1e-4));
        assert!(at(23).all(|r| (r - duck).abs() < 1e-4), "duck {duck}");
        assert!(at(39).all(|r| (r - duck).abs() < 1e-4));
        assert!(at(43).all(|r| (r - 1.0).abs() < 1e-4));
        // Ramped: the ratio of 1 ms blocks (RMS) goes from 1 to the duck over about 20 ms, in
        // steps far smaller than the duck itself (a jump would be one step of 1 - duck).
        let rms = |x: &[f32]| x.iter().map(|s| s * s).sum::<f32>().sqrt();
        let blocks: Vec<f32> = (20 * FRAME / 48..23 * FRAME / 48)
            .map(|b| rms(&outs.1[b * 48..(b + 1) * 48]) / rms(&outs.0[b * 48..(b + 1) * 48]))
            .collect();
        let span = 1.0 - duck;
        let between = blocks
            .iter()
            .filter(|&&r| r < 1.0 - 0.05 * span && r > duck + 0.05 * span)
            .count();
        assert!(between >= 15, "{between} ms between: {blocks:?}");
        for w in blocks.windows(2) {
            assert!(w[1] <= w[0] + 1e-5, "monotonic: {w:?}");
            assert!(w[0] - w[1] < span / 10.0, "{w:?}");
        }
        // The extra survives a profile change: Table's 30 dB + 10.
        ducked.set_extra_atten_db(10.0);
        ducked.command(VoiceCommand::SetProfile(ProfileId::Table));
        assert_eq!(ducked.denoise_atten_db(), 25.0 + 10.0);
        ducked.process(&mut [0.0; FRAME], &mut report);
        assert_eq!(ducked.denoise_atten_db(), 30.0 + 10.0);
        ducked.set_extra_atten_db(f32::NAN);
        assert_eq!(ducked.denoise_atten_db(), 30.0, "not a number counts as 0");
    }

    /// A denoiser that removes everything (the dry floor is all that is left), VAD 1.
    struct Silent;

    impl Denoiser for Silent {
        fn process(&mut self, out: &mut [f32; FRAME], _input: &[f32; FRAME]) -> f32 {
            *out = [0.0; FRAME];
            1.0
        }
        fn reset(&mut self) {}
    }

    /// [`Silent`] with a VAD the test sets while the chain runs (shared, as `f32` bits).
    struct Probe(std::sync::Arc<std::sync::atomic::AtomicU32>);

    impl Probe {
        fn set(vad: &std::sync::atomic::AtomicU32, v: f32) {
            vad.store(v.to_bits(), std::sync::atomic::Ordering::Relaxed);
        }
    }

    impl Denoiser for Probe {
        fn process(&mut self, out: &mut [f32; FRAME], _input: &[f32; FRAME]) -> f32 {
            *out = [0.0; FRAME];
            f32::from_bits(self.0.load(std::sync::atomic::Ordering::Relaxed))
        }
        fn reset(&mut self) {}
    }

    /// Far at its +36 dB maximum -> Ear (+24 dB maximum, 10 dB less denoiser attenuation): the
    /// gain comes down at -10 dB/s, and the denoiser's floor (the dry path) must not swell
    /// while it does. Without the compensation the floor rises 10 dB in 20 ms and then sinks
    /// 12 dB over 1.2 s: a 2-3x larger step on a steady tone.
    #[test]
    fn lowered_max_keeps_the_denoiser_floor_flat() {
        let mut c = VoiceChain::with_denoiser(
            VoiceConfig {
                profile: ProfileId::Far,
                less_delay: false,
                denoise: true,
            },
            Silent,
        );
        c.warm_up();
        let mut report = ChainReport::default();
        let mut seed = 5u64;
        // Quiet speech-like bursts: the gain climbs to Far's maximum.
        for k in 0..1_500 {
            let rms = db_to_lin(if k % 40 < 30 { -45.0 } else { -90.0 });
            let mut f = noise(&mut seed, rms);
            c.process(&mut f, &mut report);
        }
        assert_eq!(report.gain_db, 36.0);
        // A steady 2 kHz tone; Ear at frame 100.
        let mut out = Vec::new();
        for k in 0..400usize {
            if k == 100 {
                c.command(VoiceCommand::SetProfile(ProfileId::Ear));
            }
            let mut f = [0.0f32; FRAME];
            for (i, s) in f.iter_mut().enumerate() {
                let t = (k * FRAME + i) as f32 / 48_000.0;
                *s = 0.002 * (2.0 * std::f32::consts::PI * 2_000.0 * t).sin();
            }
            c.process(&mut f, &mut report);
            out.extend_from_slice(&f);
        }
        assert_eq!(report.gain_db, 24.0);
        let step = |a: usize, b: usize| {
            out[a * FRAME..b * FRAME]
                .windows(2)
                .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
        };
        let own = step(50, 99).max(step(250, 400));
        let window = step(99, 250);
        assert!(window <= own, "{window} > {own} ({:.2}x)", window / own);
    }

    /// Review M1: every ordered pair of profiles switches without a click: on a steady 2 kHz
    /// tone, with the gain at the source profile's maximum, no sample step around the switch
    /// is larger than the tone's own steps before or after it.
    #[test]
    fn every_profile_switch_is_click_free() {
        use super::super::profiles::profile;
        let all = [
            ProfileId::Ear,
            ProfileId::Hand,
            ProfileId::Table,
            ProfileId::Far,
        ];
        let mut worst = 0.0f32;
        for from in all {
            for to in all.into_iter().filter(|&t| t != from) {
                let vad = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
                Probe::set(&vad, 1.0);
                let mut c = VoiceChain::with_denoiser(
                    VoiceConfig {
                        profile: from,
                        less_delay: false,
                        denoise: true,
                    },
                    Probe(vad.clone()),
                );
                c.warm_up();
                let mut report = ChainReport::default();
                let mut seed = 5u64;
                for k in 0..1_500 {
                    let rms = db_to_lin(if k % 40 < 30 { -45.0 } else { -90.0 });
                    let mut f = noise(&mut seed, rms);
                    c.process(&mut f, &mut report);
                }
                assert_eq!(report.gain_db, profile(from).leveler_max_db, "{from:?}");
                // The tone probes the denoiser's floor across the switch, so RNNoise must not
                // call it speech: with VAD 1 it would count as speech for its first 2 s (the
                // floor still remembers the quiet frames between the bursts), sit at the speech
                // level instead of the floor, and the leveler's climb to a higher maximum would
                // show as a larger step that is no click. A switch with the speech level open
                // has its own test below.
                Probe::set(&vad, 0.0);
                let mut out = Vec::new();
                for k in 0..400usize {
                    if k == 100 {
                        c.command(VoiceCommand::SetProfile(to));
                    }
                    let mut f = [0.0f32; FRAME];
                    for (i, s) in f.iter_mut().enumerate() {
                        let t = (k * FRAME + i) as f32 / 48_000.0;
                        *s = 0.002 * (2.0 * std::f32::consts::PI * 2_000.0 * t).sin();
                    }
                    c.process(&mut f, &mut report);
                    out.extend_from_slice(&f);
                }
                let step = |a: usize, b: usize| {
                    out[a * FRAME..b * FRAME]
                        .windows(2)
                        .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
                };
                let own = step(50, 99).max(step(250, 400));
                let window = step(99, 250);
                assert!(
                    window <= own,
                    "{from:?}->{to:?}: {window} > {own} ({:.3}x)",
                    window / own
                );
                worst = worst.max(window / own);
            }
        }
        println!("worst pair step: {worst:.3}x the tone's own");
    }

    /// A profile switch while the denoiser's speech level is open (§5 step 4, device run 2):
    /// the same switches on a 2 kHz tone that RNNoise calls speech, while it is still loud
    /// against the floor. The leveler may move the level across the switch, so each frame's
    /// largest sample step is taken relative to the frame's peak: no frame of the switch's
    /// window may have a relative step more than 5 % above the tone's own frames before it.
    /// Measured worst 1.011x (Ear -> Table, the 20 ms filter ramps bend the phase); switching
    /// the EQ without its ramp gives 1.064x.
    #[test]
    fn switch_with_the_speech_level_open_is_click_free() {
        use super::super::denoise::SPEECH_ATTEN_DB;
        use super::super::profiles::profile;
        let all = [
            ProfileId::Ear,
            ProfileId::Hand,
            ProfileId::Table,
            ProfileId::Far,
        ];
        let mut worst = 0.0f32;
        for from in all {
            for to in all.into_iter().filter(|&t| t != from) {
                let mut c = VoiceChain::with_denoiser(
                    VoiceConfig {
                        profile: from,
                        less_delay: false,
                        denoise: true,
                    },
                    Silent,
                );
                c.warm_up();
                let mut report = ChainReport::default();
                let mut seed = 5u64;
                for k in 0..1_500 {
                    let rms = db_to_lin(if k % 40 < 30 { -45.0 } else { -90.0 });
                    let mut f = noise(&mut seed, rms);
                    c.process(&mut f, &mut report);
                }
                let mut out = Vec::new();
                for k in 0..170usize {
                    if k == 100 {
                        c.command(VoiceCommand::SetProfile(to));
                    }
                    let mut f = [0.0f32; FRAME];
                    for (i, s) in f.iter_mut().enumerate() {
                        let t = (k * FRAME + i) as f32 / 48_000.0;
                        *s = 0.002 * (2.0 * std::f32::consts::PI * 2_000.0 * t).sin();
                    }
                    c.process(&mut f, &mut report);
                    out.extend_from_slice(&f);
                }
                let frame = |k: usize| &out[k * FRAME..(k + 1) * FRAME];
                let peak = |k: usize| frame(k).iter().fold(0.0f32, |m, s| m.max(s.abs()));
                let rel = |k: usize| {
                    frame(k)
                        .windows(2)
                        .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
                        / peak(k)
                };
                // The speech level is open over the whole window: the tone sits 12 dB down
                // (times the gain), far above the profile's floor.
                let floor_db = profile(from)
                    .denoise_atten_db
                    .min(profile(to).denoise_atten_db);
                let open = db_to_lin(report.gain_db) * 0.002 * db_to_lin(-SPEECH_ATTEN_DB);
                let closed = db_to_lin(report.gain_db) * 0.002 * db_to_lin(-floor_db);
                assert!(
                    peak(169) > 0.5 * (open + closed),
                    "{from:?}->{to:?}: open {} vs {open}",
                    peak(169)
                );
                let own = (50..99).map(rel).fold(0.0f32, f32::max);
                let window = (99..170).map(rel).fold(0.0f32, f32::max);
                assert!(
                    window <= own * 1.05,
                    "{from:?}->{to:?}: {window} > {own} ({:.3}x)",
                    window / own
                );
                worst = worst.max(window / own);
            }
        }
        println!("worst pair relative step: {worst:.3}x the tone's own");
    }

    /// `SetAuto` belongs to the voice stage (the automatic profile): the chain ignores it.
    #[test]
    fn set_auto_changes_nothing_in_the_chain() {
        let mut c = fake_chain(0.0);
        c.command(VoiceCommand::SetAuto(true));
        c.command(VoiceCommand::SetAuto(false));
        c.process(&mut [0.0; FRAME], &mut ChainReport::default());
        assert_eq!(c.config().profile, ProfileId::Hand);
        assert!(c.config().denoise && !c.bypass());
    }

    #[test]
    fn i16_conversions_round_and_saturate() {
        let x = [0.0f32, 0.5, -1.0, 1.0, 2.0, -2.0, f32::NAN, 1.5e-5, -1.6e-5];
        let mut out = [0i16; 9];
        assert_eq!(to_i16(&x, &mut out), 4);
        assert_eq!(out, [0, 16_384, -32_768, 32_767, 32_767, -32_768, 0, 0, -1]);
        let mut back = [0.0f32; 3];
        from_i16(&[0, -32_768, 16_384], &mut back);
        assert_eq!(back, [0.0, -1.0, 0.5]);
    }
}
