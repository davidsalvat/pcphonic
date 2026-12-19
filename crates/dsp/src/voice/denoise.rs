//! The denoiser stage (§5 step 4): RNNoise (`nnnoiseless`) behind the [`Denoiser`] trait, and
//! [`DenoiseMix`], which mixes its output with a delay-matched dry path.
//!
//! RNNoise always runs, in every mode, because the leveler needs its VAD. What happens to its
//! audio depends on the mode:
//! - [`DenoiseMode::Clean`], enabled: `out = wet + a * dry_480`, with `a = 10^(-atten/20)`: the
//!   attenuation limit keeps a natural room floor instead of dead silence. Delay 480 samples.
//!   While `SpeechGate` hears the speaker, the output moves toward the dry path,
//!   `out = wet + a * dry + k * (dry - wet)` with `k = s - a` and `s` the speech level
//!   ([`SPEECH_ATTEN_DB`]): RNNoise gates parts of words at a low signal-to-noise ratio, and this
//!   keeps them (device run 2), without making the speech RNNoise kept any louder.
//! - Clean, disabled: `out = dry_480`. The delay does not change when the denoiser is toggled.
//! - [`DenoiseMode::LessDelay`]: `out = input`, undelayed; only the VAD is used.
//!
//! Threading: `easyfft` (inside `nnnoiseless`) keeps its FFT scratch in thread-local maps that
//! are filled on the first call on each thread. Run a denoiser on one thread only, and call
//! [`DenoiseMix::warm_up`] on that thread before audio flows; after it nothing allocates.

use super::biquad::{Biquad, Coeffs};
use super::floor::NoiseFloor;
use super::{FRAME, db_to_lin};
use nnnoiseless::DenoiseState;
use std::f64::consts::FRAC_1_SQRT_2;

/// Algorithmic delay of RNNoise (STFT overlap-add, one frame), samples.
pub const DENOISE_DELAY: usize = 480;
/// Length of the enable/disable crossfade (10 ms), samples.
const FADE: u32 = 480;
/// Length of the attenuation ramp (20 ms), samples.
const ATTEN_RAMP: u32 = 960;
/// While the speaker is heard, the output is moved toward the dry path until it is at most
/// this far down, dB. At a low signal-to-noise ratio RNNoise gates parts of words, which sounds
/// choppy (device run 2); this brings them back, and the profile's attenuation returns in the
/// pauses.
pub const SPEECH_ATTEN_DB: f32 = 12.0;
/// VAD that starts a phrase: only a loud frame RNNoise is sure about. Noise that RNNoise half
/// takes for speech (a television, a fan's swings) rarely reaches it.
const PHRASE_VAD: f32 = 0.95;
/// VAD that keeps a phrase going, below the leveler's 0.6: at a low signal-to-noise ratio
/// RNNoise's VAD sags inside the very words it gates.
const SPEECH_VAD: f32 = 0.3;
/// Frames without speech that end a phrase (150 ms): longer than the gaps inside words, so the
/// next word needs [`PHRASE_VAD`] again only after a real pause.
const PHRASE_GAP_FRAMES: u32 = 15;
/// A frame is loud when its speech-band energy is 4 dB (this power ratio) above that band's
/// noise floor. RNNoise's VAD reads stationary noise as speech (pink noise about 0.99), so the
/// VAD alone would open the dry path in every pause.
const SPEECH_MARGIN: f64 = 2.511_886_431_509_58;
/// The band the gate measures, Hz (2nd-order Butterworth high- and low-pass): where speech
/// stands out, above the rumble of fans, which swings far more than speech from one 10 ms frame
/// to the next.
const SPEECH_BAND_HZ: (f64, f64) = (300.0, 4_000.0);
/// Loud frames after the last speech frame that still count as speech (100 ms, VAD dips inside
/// words). A quiet frame ends the hold, so it never reaches into a pause.
const SPEECH_HOLD_FRAMES: u32 = 10;
/// Samples for the speech level to open fully (5 ms) and to close fully (20 ms).
const SPEECH_ATTACK: f32 = 240.0;
const SPEECH_RELEASE: f32 = 960.0;
/// RNNoise works on `i16`-scaled floats.
const PCM_SCALE: f32 = 32_768.0;
/// Silent frames that [`RnnDenoiser::reset`] runs through RNNoise: 4 frames (1 920 samples)
/// cover its whole history (pitch buffer 1 728 samples, synthesis overlap 480), and 4 more let
/// its internal high-pass (poles at radius 0.998) decay by a further 0.998^1920, about -33 dB.
const FLUSH_FRAMES: usize = 8;
/// Frames of low-level noise run through a scratch RNNoise state by [`RnnDenoiser::warm_up`].
const WARM_UP_FRAMES: u64 = 10;

/// A denoiser working on 480-sample frames at 48 kHz.
pub trait Denoiser: Send {
    /// Denoises `input` (on [-1, 1]) into `out`, delayed by exactly 480 samples. Returns the
    /// voice-activity probability (0 to 1) of the current input frame.
    fn process(&mut self, out: &mut [f32; FRAME], input: &[f32; FRAME]) -> f32;
    /// Forgets the audio history, without allocating: the next output carries nothing of the
    /// audio before the reset.
    fn reset(&mut self);
    /// Does whatever per-thread setup the first [`Denoiser::process`] would otherwise do (and
    /// allocate for), without touching the denoiser's state. Call it on the processing thread
    /// before real-time use. Nothing by default.
    fn warm_up(&mut self) {}
}

/// RNNoise via `nnnoiseless`. No allocation after [`RnnDenoiser::new`] and, on the thread that
/// runs it, [`Denoiser::warm_up`].
pub struct RnnDenoiser {
    state: Box<DenoiseState<'static>>,
    scratch_in: [f32; FRAME],
    scratch_out: [f32; FRAME],
}

impl Default for RnnDenoiser {
    fn default() -> Self {
        Self::new()
    }
}

impl RnnDenoiser {
    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
            scratch_in: [0.0; FRAME],
            scratch_out: [0.0; FRAME],
        }
    }
}

impl Denoiser for RnnDenoiser {
    fn process(&mut self, out: &mut [f32; FRAME], input: &[f32; FRAME]) -> f32 {
        // A non-finite sample would poison RNNoise's recurrent state for good: it counts as 0.
        for (d, &s) in self.scratch_in.iter_mut().zip(input) {
            *d = if s.is_finite() { s * PCM_SCALE } else { 0.0 };
        }
        let vad = self
            .state
            .process_frame(&mut self.scratch_out, &self.scratch_in);
        for (o, &s) in out.iter_mut().zip(&self.scratch_out) {
            *o = s / PCM_SCALE;
        }
        if vad.is_finite() {
            vad.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// Runs [`FLUSH_FRAMES`] frames of silence through RNNoise, so its input history, pitch
    /// buffer and overlap-add memory hold no trace of earlier audio.
    ///
    /// Not a fresh state: `nnnoiseless` 0.5.2 offers no public way to rebuild one in place
    /// (`DenoiseState::default` is crate-private and `new`/`clone` allocate). The recurrent
    /// (GRU) state and the last band gains are kept, as they are across any pause in speech;
    /// RNNoise re-adapts them within a few frames of new audio.
    fn reset(&mut self) {
        self.scratch_in = [0.0; FRAME];
        for _ in 0..FLUSH_FRAMES {
            self.state
                .process_frame(&mut self.scratch_out, &self.scratch_in);
        }
        self.scratch_out = [0.0; FRAME];
    }

    /// Runs low-level noise and a silent frame through a scratch RNNoise state (allocated and
    /// dropped here), which fills this thread's FFT scratch for both RNNoise paths.
    fn warm_up(&mut self) {
        let mut scratch = DenoiseState::new();
        let mut seed: u32 = 0x2545_F491;
        let mut input = [0.0f32; FRAME];
        let mut out = [0.0f32; FRAME];
        for k in 0..=WARM_UP_FRAMES {
            for s in input.iter_mut() {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                // About -40 dBFS of white noise; the last frame is silent.
                let amp = if k == WARM_UP_FRAMES { 0.0 } else { 300.0 };
                *s = amp * (seed as f32 / u32::MAX as f32 * 2.0 - 1.0);
            }
            scratch.process_frame(&mut out, &input);
        }
    }
}

/// A fixed delay of `N` samples (a ring over a fixed array).
#[derive(Clone, Debug)]
pub struct DelayLine<const N: usize> {
    ring: [f32; N],
    /// Next slot: holds the sample written `N` samples ago.
    pos: usize,
}

impl<const N: usize> Default for DelayLine<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> DelayLine<N> {
    pub fn new() -> Self {
        Self {
            ring: [0.0; N],
            pos: 0,
        }
    }

    /// Delays `buf` in place by `N` samples (any length per call).
    pub fn process(&mut self, buf: &mut [f32]) {
        if N == 0 {
            return;
        }
        for s in buf.iter_mut() {
            std::mem::swap(&mut self.ring[self.pos], s);
            self.pos += 1;
            if self.pos == N {
                self.pos = 0;
            }
        }
    }

    /// Fills the line with silence.
    pub fn reset(&mut self) {
        self.ring = [0.0; N];
        self.pos = 0;
    }
}

/// How the denoiser's audio is used. Fixed for a session: changing it changes the delay.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DenoiseMode {
    /// Denoised (or, when disabled, dry) audio delayed by 480 samples.
    Clean,
    /// The input, undelayed; RNNoise runs for its VAD only.
    LessDelay,
}

/// Decides, per input frame, whether the speaker is heard (for [`SPEECH_ATTEN_DB`]).
///
/// A frame is speech when it is loud (its 300 Hz - 4 kHz energy at least 4 dB above that band's
/// noise floor) and RNNoise calls it speech (VAD >= 0.3, or a VAD dip of up to 100 ms after
/// such a frame), inside a phrase. A phrase starts at a loud frame with VAD >= 0.95 and ends
/// after 150 ms without speech. Both the energy and the phrase rule keep noise out of it: the
/// first stationary noise, which RNNoise's VAD takes for speech, the second noise that is not
/// stationary (a television, a fan's swings) and that RNNoise half takes for speech.
pub(crate) struct SpeechGate {
    floor: NoiseFloor,
    band: [Biquad; 2],
    scratch: [f32; FRAME],
    /// Loud frames that still count as speech after the last speech frame.
    hold: u32,
    in_phrase: bool,
    /// Frames since the last speech frame.
    gap: u32,
}

impl SpeechGate {
    pub(crate) fn new() -> Self {
        Self {
            floor: NoiseFloor::new(SPEECH_MARGIN),
            band: [
                Biquad::new(Coeffs::highpass(SPEECH_BAND_HZ.0, FRAC_1_SQRT_2)),
                Biquad::new(Coeffs::lowpass(SPEECH_BAND_HZ.1, FRAC_1_SQRT_2)),
            ],
            scratch: [0.0; FRAME],
            hold: 0,
            in_phrase: false,
            gap: 0,
        }
    }

    /// Takes one input frame that carries the linear gain `gain` (the floor is referred to
    /// the signal before it, so a moving gain does not move it) and RNNoise's VAD for it.
    /// Returns whether the speaker is heard.
    pub(crate) fn push(&mut self, input: &[f32; FRAME], gain: f32, vad: f32) -> bool {
        self.scratch = *input;
        for b in &mut self.band {
            b.process_block(&mut self.scratch);
        }
        let ms = self
            .scratch
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum::<f64>()
            / FRAME as f64;
        let g2 = f64::from(gain) * f64::from(gain);
        let loud = self.floor.push(if g2 > 0.0 { ms / g2 } else { 0.0 });
        if loud && vad >= SPEECH_VAD {
            self.hold = SPEECH_HOLD_FRAMES;
        } else if loud {
            self.hold = self.hold.saturating_sub(1);
        } else {
            self.hold = 0;
        }
        let speech = loud && (vad >= SPEECH_VAD || self.hold > 0);
        if loud && vad >= PHRASE_VAD {
            self.in_phrase = true;
        }
        if speech {
            self.gap = 0;
        } else {
            self.gap = self.gap.saturating_add(1);
            if self.gap >= PHRASE_GAP_FRAMES {
                self.in_phrase = false;
            }
        }
        speech && self.in_phrase
    }

    /// Forgets the noise floor, the filters and any phrase.
    pub(crate) fn reset(&mut self) {
        *self = Self::new();
    }
}

/// The denoiser stage: RNNoise output mixed with an attenuated, delay-matched dry path.
/// No allocation after [`DenoiseMix::new`] and [`DenoiseMix::warm_up`] (on the processing
/// thread).
pub struct DenoiseMix<D: Denoiser> {
    denoiser: D,
    mode: DenoiseMode,
    delay: DelayLine<DENOISE_DELAY>,
    wet: [f32; FRAME],
    /// Delay-matched dry frame of the last call.
    dry: [f32; FRAME],
    enabled: bool,
    /// Crossfade position, 0 (dry) ..= [`FADE`] (denoised).
    fade: u32,
    /// Dry-path factor `a`, its target, per-sample step and the samples left in its ramp.
    atten: f32,
    atten_target: f32,
    atten_step: f32,
    atten_left: u32,
    /// Dry-path factor while speech is heard, its target, per-sample step and ramp samples left.
    speech: f32,
    speech_target: f32,
    speech_step: f32,
    speech_left: u32,
    /// How open the speech level is, 0 (profile attenuation) ..= 1 (`speech`).
    open: f32,
    gate: SpeechGate,
}

/// `db_to_lin(-db)` for a finite, non-negative attenuation (anything else counts as 0 dB).
fn atten_factor(db: f32) -> f32 {
    if db.is_finite() && db > 0.0 {
        db_to_lin(-db)
    } else {
        1.0
    }
}

impl<D: Denoiser> DenoiseMix<D> {
    /// A stage around `denoiser`, enabled, with the dry path `atten_db` dB down.
    pub fn new(denoiser: D, mode: DenoiseMode, atten_db: f32) -> Self {
        let a = atten_factor(atten_db);
        Self {
            denoiser,
            mode,
            delay: DelayLine::new(),
            wet: [0.0; FRAME],
            dry: [0.0; FRAME],
            enabled: true,
            fade: FADE,
            atten: a,
            atten_target: a,
            atten_step: 0.0,
            atten_left: 0,
            speech: atten_factor(SPEECH_ATTEN_DB),
            speech_target: atten_factor(SPEECH_ATTEN_DB),
            speech_step: 0.0,
            speech_left: 0,
            open: 0.0,
            gate: SpeechGate::new(),
        }
    }

    /// Per-thread setup of the denoiser; see [`Denoiser::warm_up`]. The stage's state is not
    /// touched.
    pub fn warm_up(&mut self) {
        self.denoiser.warm_up();
    }

    /// Processes one frame in place. Returns the VAD probability of the input frame.
    pub fn process(&mut self, buf: &mut [f32; FRAME]) -> f32 {
        self.process_at_gain(buf, 1.0)
    }

    /// [`DenoiseMix::process`] for a frame that already carries the linear gain `gain`: the
    /// speech gate's noise floor is referred to the signal before it, so a moving gain does not
    /// move the floor.
    pub fn process_at_gain(&mut self, buf: &mut [f32; FRAME], gain: f32) -> f32 {
        let vad = self.denoiser.process(&mut self.wet, buf);
        self.dry = *buf;
        if self.mode == DenoiseMode::LessDelay {
            return vad;
        }
        // The VAD and the energy are of the input frame, one frame ahead of the delayed output,
        // so the speech level opens just before the word.
        let speech = self.gate.push(&self.dry, gain, vad);
        self.delay.process(&mut self.dry);
        for ((o, &w), &d) in buf.iter_mut().zip(&self.wet).zip(&self.dry) {
            self.open = if speech {
                (self.open + 1.0 / SPEECH_ATTACK).min(1.0)
            } else {
                (self.open - 1.0 / SPEECH_RELEASE).max(0.0)
            };
            if self.speech_left > 0 {
                self.speech_left -= 1;
                self.speech = if self.speech_left == 0 {
                    self.speech_target
                } else {
                    self.speech + self.speech_step
                };
            }
            if self.atten_left > 0 {
                self.atten_left -= 1;
                self.atten = if self.atten_left == 0 {
                    self.atten_target
                } else {
                    self.atten + self.atten_step
                };
            }
            if self.enabled && self.fade < FADE {
                self.fade += 1;
            } else if !self.enabled && self.fade > 0 {
                self.fade -= 1;
            }
            // While speech is heard the output moves from the denoised mix toward the dry path
            // by `k`: what RNNoise removed comes back `k` (gated syllables, and the noise
            // under the voice), while speech that RNNoise kept stays at its level, so the
            // leveler and the loudness see the same voice as without it.
            let k = (self.open * self.speech - self.atten).max(0.0);
            let on = w + self.atten * d + k * (d - w);
            *o = if self.fade == FADE {
                on
            } else if self.fade == 0 {
                d
            } else {
                let k = self.fade as f32 / FADE as f32;
                d + k * (on - d)
            };
        }
        vad
    }

    /// The delay-matched dry frame of the last [`DenoiseMix::process`] call (for "Original"):
    /// the input delayed by [`DenoiseMix::latency`] samples.
    pub fn dry(&self) -> &[f32; FRAME] {
        &self.dry
    }

    /// Turns the denoised output on or off with a 10 ms linear crossfade; the delay stays the
    /// same. No effect on the output in [`DenoiseMode::LessDelay`].
    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    /// Sets the dry path's attenuation, ramped linearly over 20 ms.
    pub fn set_atten_db(&mut self, db: f32) {
        self.atten_target = atten_factor(db);
        self.atten_step = (self.atten_target - self.atten) / ATTEN_RAMP as f32;
        self.atten_left = ATTEN_RAMP;
    }

    /// Sets the dry path's attenuation while speech is heard, ramped linearly over 20 ms.
    pub fn set_speech_atten_db(&mut self, db: f32) {
        self.speech_target = atten_factor(db);
        self.speech_step = (self.speech_target - self.speech) / ATTEN_RAMP as f32;
        self.speech_left = ATTEN_RAMP;
    }

    /// Delay of the output, samples: 480 in clean mode, 0 in less-delay mode.
    pub fn latency(&self) -> usize {
        match self.mode {
            DenoiseMode::Clean => DENOISE_DELAY,
            DenoiseMode::LessDelay => 0,
        }
    }

    /// Forgets the audio history (denoiser and delay line) and finishes any crossfade or
    /// attenuation ramp at once.
    pub fn reset(&mut self) {
        self.denoiser.reset();
        self.delay.reset();
        self.wet = [0.0; FRAME];
        self.dry = [0.0; FRAME];
        self.fade = if self.enabled { FADE } else { 0 };
        self.atten = self.atten_target;
        self.atten_left = 0;
        self.speech = self.speech_target;
        self.speech_left = 0;
        self.open = 0.0;
        self.gate.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in denoiser: the wet output is the input delayed by 480 samples times `gain`,
    /// and the VAD is a frame counter.
    struct Fake {
        line: DelayLine<DENOISE_DELAY>,
        gain: f32,
        frames: u32,
        resets: u32,
    }

    impl Fake {
        fn new(gain: f32) -> Self {
            Self {
                line: DelayLine::new(),
                gain,
                frames: 0,
                resets: 0,
            }
        }
    }

    impl Denoiser for Fake {
        fn process(&mut self, out: &mut [f32; FRAME], input: &[f32; FRAME]) -> f32 {
            *out = *input;
            self.line.process(out);
            for s in out.iter_mut() {
                *s *= self.gain;
            }
            self.frames += 1;
            self.frames as f32 / 1_000.0
        }
        fn reset(&mut self) {
            self.line.reset();
            self.resets += 1;
        }
    }

    fn ramp_frame(k: usize) -> [f32; FRAME] {
        let mut f = [0.0f32; FRAME];
        for (i, s) in f.iter_mut().enumerate() {
            *s = ((k * FRAME + i) % 997) as f32 / 997.0 - 0.5;
        }
        f
    }

    #[test]
    fn delay_line_delays_by_n_across_any_chunking() {
        let x: Vec<f32> = (1..=2_000).map(|v| v as f32).collect();
        let mut line = DelayLine::<480>::new();
        let mut y = x.clone();
        let (a, rest) = y.split_at_mut(7);
        line.process(a);
        let (b, c) = rest.split_at_mut(1_000);
        line.process(b);
        line.process(c);
        assert!(y[..480].iter().all(|&v| v == 0.0));
        assert_eq!(&y[480..], &x[..x.len() - 480]);
        line.reset();
        let mut z = [5.0f32; 480];
        line.process(&mut z);
        assert!(z.iter().all(|&v| v == 0.0));
        let mut none = [1.0f32, 2.0];
        DelayLine::<0>::new().process(&mut none);
        assert_eq!(none, [1.0, 2.0]);
    }

    #[test]
    fn clean_mixes_wet_and_attenuated_delayed_dry() {
        let mut mix = DenoiseMix::new(Fake::new(0.5), DenoiseMode::Clean, 20.0);
        let a = db_to_lin(-20.0);
        let mut prev = [0.0f32; FRAME];
        for k in 0..4 {
            let x = ramp_frame(k);
            let mut buf = x;
            let vad = mix.process(&mut buf);
            assert_eq!(vad, (k + 1) as f32 / 1_000.0);
            assert_eq!(mix.dry(), &prev, "dry is the input delayed by one frame");
            for i in 0..FRAME {
                let want = 0.5 * prev[i] + a * prev[i];
                assert!((buf[i] - want).abs() < 1e-6, "frame {k} sample {i}");
            }
            prev = x;
        }
    }

    #[test]
    fn disabling_crossfades_linearly_over_10_ms_to_the_dry_path() {
        // Wet is 0, so the enabled output is a * dry and the disabled one is dry.
        let mut mix = DenoiseMix::new(Fake::new(0.0), DenoiseMode::Clean, 20.0);
        let a = db_to_lin(-20.0);
        let mut one = [1.0f32; FRAME];
        mix.process(&mut one);
        mix.set_enabled(false);
        let mut buf = [1.0f32; FRAME];
        mix.process(&mut buf);
        for (i, &s) in buf.iter().enumerate() {
            let k = (FADE - 1 - i as u32) as f32 / FADE as f32;
            let want = 1.0 + k * (a - 1.0);
            assert!((s - want).abs() < 1e-6, "sample {i}: {s} vs {want}");
        }
        assert_eq!(buf[FRAME - 1], 1.0, "fully dry after 480 samples");
        assert_eq!(mix.latency(), 480);
        mix.set_enabled(true);
        let mut buf = [1.0f32; FRAME];
        mix.process(&mut buf);
        assert!((buf[FRAME - 1] - a).abs() < 1e-7, "back to a * dry");
        let step = buf
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(
            step <= (1.0 - a) / FADE as f32 + 1e-6,
            "linear: step {step}"
        );
    }

    #[test]
    fn attenuation_ramps_over_20_ms() {
        let mut mix = DenoiseMix::new(Fake::new(0.0), DenoiseMode::Clean, 25.0);
        let mut one = [1.0f32; FRAME];
        mix.process(&mut one);
        mix.set_atten_db(5.0);
        let (from, to) = (db_to_lin(-25.0), db_to_lin(-5.0));
        let mut first = [1.0f32; FRAME];
        mix.process(&mut first);
        let mut second = [1.0f32; FRAME];
        mix.process(&mut second);
        let step = (to - from) / ATTEN_RAMP as f32;
        assert!((first[0] - (from + step)).abs() < 1e-5);
        assert!((first[FRAME - 1] - (from + step * FRAME as f32)).abs() < 1e-4);
        assert_eq!(second[FRAME - 1], to, "lands exactly on the target");
        assert!(first.windows(2).all(|w| w[1] > w[0]), "monotonic ramp");
    }

    #[test]
    fn less_delay_passes_input_and_ignores_the_toggle() {
        let mut mix = DenoiseMix::new(Fake::new(0.0), DenoiseMode::LessDelay, 25.0);
        assert_eq!(mix.latency(), 0);
        for k in 0..3 {
            if k == 1 {
                mix.set_enabled(false);
            }
            let x = ramp_frame(k);
            let mut buf = x;
            let vad = mix.process(&mut buf);
            assert_eq!(vad, (k + 1) as f32 / 1_000.0, "the denoiser still runs");
            assert_eq!(buf, x);
            assert_eq!(mix.dry(), &x);
        }
    }

    #[test]
    fn reset_clears_history_and_finishes_ramps() {
        let mut mix = DenoiseMix::new(Fake::new(1.0), DenoiseMode::Clean, 25.0);
        let mut buf = ramp_frame(0);
        mix.process(&mut buf);
        mix.set_enabled(false);
        mix.set_atten_db(0.0);
        mix.reset();
        assert_eq!(mix.denoiser.resets, 1);
        let mut zero = [0.0f32; FRAME];
        mix.process(&mut zero);
        assert!(
            zero.iter().all(|&s| s == 0.0),
            "no audio from before the reset"
        );
        let mut ones = [1.0f32; FRAME];
        mix.process(&mut ones);
        assert!(ones.iter().all(|&s| s == 0.0), "still the delayed silence");
        let mut ones = [1.0f32; FRAME];
        mix.process(&mut ones);
        assert!(ones.iter().all(|&s| s == 1.0), "disabled at once: dry only");
    }

    /// A stand-in denoiser with a chosen VAD: the wet output is the input delayed by 480
    /// samples times `gain`.
    struct VadFake {
        line: DelayLine<DENOISE_DELAY>,
        gain: f32,
        vad: f32,
    }

    impl VadFake {
        fn new(gain: f32) -> Self {
            Self {
                line: DelayLine::new(),
                gain,
                vad: 0.0,
            }
        }
    }

    impl Denoiser for VadFake {
        fn process(&mut self, out: &mut [f32; FRAME], input: &[f32; FRAME]) -> f32 {
            *out = *input;
            self.line.process(out);
            for s in out.iter_mut() {
                *s *= self.gain;
            }
            self.vad
        }
        fn reset(&mut self) {
            self.line.reset();
        }
    }

    /// Frame `k` of a 1 kHz tone at amplitude `amp` (in the gate's band).
    fn tone(k: usize, amp: f32) -> [f32; FRAME] {
        let mut f = [0.0f32; FRAME];
        for (i, s) in f.iter_mut().enumerate() {
            let t = (k * FRAME + i) as f32 / 48_000.0;
            *s = amp * (2.0 * std::f32::consts::PI * 1_000.0 * t).sin();
        }
        f
    }

    /// Runs `frames` frames of the tone at `amp` with VAD `vad` through `mix` (whose denoiser
    /// removes everything) and returns the dry factor of each output sample where the dry
    /// path is not near a zero crossing: `out / dry`.
    fn factors(
        mix: &mut DenoiseMix<VadFake>,
        k0: usize,
        frames: usize,
        amp: f32,
        vad: f32,
    ) -> Vec<f32> {
        mix.denoiser.vad = vad;
        let mut f = Vec::new();
        for k in k0..k0 + frames {
            let mut buf = tone(k, amp);
            mix.process(&mut buf);
            for (&o, &d) in buf.iter().zip(mix.dry()) {
                if d.abs() > 0.5 * amp {
                    f.push(o / d);
                }
            }
        }
        f
    }

    /// 3 s of the tone at -60 dBFS with VAD 0: the gate's noise floor.
    fn quiet_room(mix: &mut DenoiseMix<VadFake>) -> usize {
        factors(mix, 0, 300, 1e-3, 0.0);
        300
    }

    #[test]
    fn speech_brings_the_dry_path_to_the_speech_level_and_pauses_take_it_back() {
        let mut mix = DenoiseMix::new(VadFake::new(0.0), DenoiseMode::Clean, 25.0);
        let (atten, speech) = (db_to_lin(-25.0), db_to_lin(-SPEECH_ATTEN_DB));
        let k = quiet_room(&mut mix);
        // A confident, loud frame (30 dB above the floor) starts a phrase; 10 ms later the
        // speech level is reached.
        let open = factors(&mut mix, k, 5, 0.03, 1.0);
        assert!(
            (open[open.len() - 1] - speech).abs() < 1e-4,
            "{}",
            open[open.len() - 1]
        );
        // The phrase goes on while the VAD sags to 0.3...
        let sag = factors(&mut mix, k + 5, 20, 0.03, 0.3);
        assert!(sag.iter().all(|&f| (f - speech).abs() < 1e-4), "kept open");
        // ...and a quiet frame closes it within 20 ms, back to the profile's attenuation,
        // even with the VAD at 1 (stationary noise reads as speech).
        let closed = factors(&mut mix, k + 25, 5, 1e-3, 1.0);
        assert!((closed[closed.len() - 1] - atten).abs() < 1e-5);
    }

    #[test]
    fn a_phrase_needs_a_confident_start_and_ends_in_a_pause() {
        let mut mix = DenoiseMix::new(VadFake::new(0.0), DenoiseMode::Clean, 25.0);
        let (atten, speech) = (db_to_lin(-25.0), db_to_lin(-SPEECH_ATTEN_DB));
        let mut k = quiet_room(&mut mix);
        // Loud noise that RNNoise half takes for speech: no phrase.
        let half = factors(&mut mix, k, 30, 0.03, 0.8);
        k += 30;
        assert!(
            half.iter().all(|&f| (f - atten).abs() < 1e-5),
            "never opens"
        );
        factors(&mut mix, k, 300, 1e-3, 0.0);
        k += 300;
        factors(&mut mix, k, 3, 0.03, 1.0);
        k += 3;
        let on = factors(&mut mix, k, 3, 0.03, 0.8);
        k += 3;
        assert!((on[on.len() - 1] - speech).abs() < 1e-4, "a phrase");
        // A 140 ms gap keeps the phrase; the next word opens at once with VAD 0.8.
        factors(&mut mix, k, PHRASE_GAP_FRAMES as usize - 1, 1e-3, 0.0);
        k += PHRASE_GAP_FRAMES as usize - 1;
        let next = factors(&mut mix, k, 3, 0.03, 0.8);
        k += 3;
        assert!((next[next.len() - 1] - speech).abs() < 1e-4, "same phrase");
        // A 150 ms pause ends it (plus one frame: the band filters ring into the first quiet
        // frame after the word): the same word now needs a confident start again.
        factors(&mut mix, k, PHRASE_GAP_FRAMES as usize + 1, 1e-3, 0.0);
        k += PHRASE_GAP_FRAMES as usize + 1;
        let after = factors(&mut mix, k, 5, 0.03, 0.8);
        assert!((after[after.len() - 1] - atten).abs() < 1e-5, "phrase over");
    }

    #[test]
    fn speech_level_ramps_are_click_free() {
        let mut mix = DenoiseMix::new(VadFake::new(0.0), DenoiseMode::Clean, 25.0);
        let k = quiet_room(&mut mix);
        let speech = db_to_lin(-SPEECH_ATTEN_DB);
        // Every output sample, not only those far from a zero crossing.
        let mut out = Vec::new();
        let mut dry = Vec::new();
        for (j, (amp, vad)) in [(0.03f32, 1.0f32); 6]
            .into_iter()
            .chain([(1e-3, 1.0); 6])
            .enumerate()
        {
            mix.denoiser.vad = vad;
            let mut buf = tone(k + j, amp);
            mix.process(&mut buf);
            out.extend_from_slice(&buf);
            dry.extend_from_slice(mix.dry());
        }
        // The dry factor moves by at most speech / 240 per sample (5 ms attack) and the tone's
        // own step is 2 pi 1000 / 48000 of its amplitude: no step beyond both.
        let tone_step = 2.0 * std::f32::consts::PI * 1_000.0 / 48_000.0 * 0.03;
        let max_step = out
            .windows(2)
            .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(
            max_step <= speech * tone_step + speech / SPEECH_ATTACK * 0.03 + 1e-6,
            "step {max_step}"
        );
        let peak = dry.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.02, "the loud tone went through the dry path");
    }

    #[test]
    fn speech_that_rnnoise_kept_keeps_its_level() {
        // Wet = dry: a frame RNNoise did not touch comes out the same with or without the
        // speech level, so the leveler and the loudness do not see it.
        let mut mix = DenoiseMix::new(VadFake::new(1.0), DenoiseMode::Clean, 25.0);
        let k = quiet_room(&mut mix);
        let open = factors(&mut mix, k, 10, 0.03, 1.0);
        let want = 1.0 + db_to_lin(-25.0);
        assert!(open.iter().all(|&f| (f - want).abs() < 1e-4));
    }

    #[test]
    fn the_gate_floor_ignores_the_applied_gain() {
        // Steady noise, its gain climbing 12 dB over 1 s, VAD 1: referred to the input it
        // never rises above its floor, so it never counts as speech.
        let mut mix = DenoiseMix::new(VadFake::new(0.0), DenoiseMode::Clean, 25.0);
        mix.denoiser.vad = 1.0;
        let atten = db_to_lin(-25.0);
        for k in 0..400usize {
            let gain = db_to_lin(12.0 * (k.saturating_sub(300) as f32 / 100.0));
            let mut buf = tone(k, 1e-3);
            for s in buf.iter_mut() {
                *s *= gain;
            }
            mix.process_at_gain(&mut buf, gain);
            if k > 300 {
                for (&o, &d) in buf.iter().zip(mix.dry()) {
                    if d.abs() > 0.5e-3 {
                        assert!((o / d - atten).abs() < 1e-5, "frame {k}");
                    }
                }
            }
        }
    }

    #[test]
    fn reset_closes_the_speech_level() {
        let mut mix = DenoiseMix::new(VadFake::new(0.0), DenoiseMode::Clean, 25.0);
        let k = quiet_room(&mut mix);
        factors(&mut mix, k, 5, 0.03, 1.0);
        mix.reset();
        // Right after a reset there is no floor yet: nothing is loud, the profile's
        // attenuation holds from the first sample.
        let after = factors(&mut mix, k + 5, 5, 0.03, 1.0);
        let atten = db_to_lin(-25.0);
        assert!(after.iter().all(|&f| (f - atten).abs() < 1e-5));
    }

    #[test]
    fn bad_attenuation_counts_as_zero_db() {
        assert_eq!(atten_factor(f32::NAN), 1.0);
        assert_eq!(atten_factor(-3.0), 1.0);
        assert!((atten_factor(25.0) - 0.056_234).abs() < 1e-5);
    }

    fn noise(seed: u32, amp: f32) -> [f32; FRAME] {
        let mut s = seed | 1;
        let mut f = [0.0f32; FRAME];
        for v in f.iter_mut() {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            *v = amp * (s as f32 / u32::MAX as f32 * 2.0 - 1.0);
        }
        f
    }

    #[test]
    fn rnn_silence_in_silence_out_and_vad_in_range() {
        let mut d = RnnDenoiser::new();
        let mut out = [1.0f32; FRAME];
        for _ in 0..5 {
            let vad = d.process(&mut out, &[0.0; FRAME]);
            assert_eq!(vad, 0.0);
            assert!(out.iter().all(|&s| s == 0.0));
        }
        for k in 0..20 {
            let vad = d.process(&mut out, &noise(k + 1, 0.3));
            assert!((0.0..=1.0).contains(&vad));
            assert!(out.iter().all(|s| s.is_finite()));
        }
    }

    #[test]
    fn rnn_non_finite_input_does_not_poison_the_state() {
        let mut d = RnnDenoiser::new();
        let mut out = [0.0f32; FRAME];
        let mut bad = noise(3, 0.3);
        bad[10] = f32::NAN;
        bad[20] = f32::INFINITY;
        d.process(&mut out, &bad);
        for k in 0..10 {
            let vad = d.process(&mut out, &noise(k + 7, 0.3));
            assert!(vad.is_finite());
            assert!(out.iter().all(|s| s.is_finite()), "frame {k}");
        }
    }

    #[test]
    fn rnn_reset_leaves_nothing_of_earlier_audio() {
        let mut d = RnnDenoiser::new();
        let mut out = [0.0f32; FRAME];
        for k in 0..50 {
            d.process(&mut out, &noise(k + 1, 0.9));
        }
        d.reset();
        let mut peak = 0.0f32;
        for _ in 0..3 {
            d.process(&mut out, &[0.0; FRAME]);
            peak = out.iter().fold(peak, |m, s| m.max(s.abs()));
        }
        // -100 dBFS: inaudible, far below any noise floor the chain lets through.
        assert!(peak < 1e-5, "peak after reset {peak}");
    }

    #[test]
    fn rnn_wet_delay_is_one_frame() {
        // A click in frame 1 comes out 480 samples later, in frame 2.
        let mut d = RnnDenoiser::new();
        let mut out = [0.0f32; FRAME];
        let mut x = [0.0f32; FRAME];
        d.process(&mut out, &x);
        x[100] = 0.5;
        d.process(&mut out, &x);
        let first = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        d.process(&mut out, &[0.0; FRAME]);
        let (at, _) = out
            .iter()
            .enumerate()
            .fold((0, 0.0f32), |(bi, bm), (i, s)| {
                if s.abs() > bm { (i, s.abs()) } else { (bi, bm) }
            });
        assert!(first < 1e-3, "nothing before the delay: {first}");
        assert!((at as isize - 100).abs() <= 1, "click at {at}");
    }
}
