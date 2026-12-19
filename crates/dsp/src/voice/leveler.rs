//! The leveler: a slow automatic gain that brings speech to -18 LUFS (§5 steps 3 and 5).
//!
//! [`Leveler::apply`] puts the current gain on the signal before the denoiser, ramping per
//! sample from the previous frame's gain. [`Leveler::measure`] reads the post-denoiser signal
//! with a K-weighted meter in 100 ms blocks; a block counts when its mean VAD is at least 0.6 and
//! it is above -70 LUFS. The loudness of the counted blocks in the last 3 s sets the target, and
//! the gain slews toward it at +3 dB/s up (+12 dB/s for the first 2 s of counted speech) and
//! -10 dB/s down. The gain only moves right after a counted block: in pauses and noise it holds.
//! Once it reaches its target it settles, and moves again only when the target leaves a
//! +-0.5 dB deadband. After a peak-guard drop the gain does not rise for 1 s, so the guard and
//! the slow rise never take turns.
//!
//! The gain acts on the signal it measures, so the leveler is a feedback loop. To keep the 3 s
//! window from lagging behind the gain (and overshooting), each counted block is stored referred
//! to the leveler's input: its mean square divided by the power gain applied during the block.
//! The target is then `g + (-18 - loudness)` with `loudness` the window at the current gain.
//!
//! Approximation: the referral uses the gain at the end of the latest [`Leveler::apply`] for the
//! whole measured frame. It ignores the intra-frame ramp and, in clean mode, the denoiser's
//! one-frame delay, so a block is off by at most one frame of slew (<= 0.12 dB), about 0.1 dB
//! after a peak-guard drop: negligible against the +-2 LU target.

use super::KMeter;
use super::{FRAME, RATE};

/// Loudness target, LUFS.
const TARGET_LUFS: f64 = -18.0;
/// Lower end of the gain clamp, dB.
const MIN_DB: f32 = -10.0;
/// Gain at start, dB.
const START_DB: f32 = 12.0;
/// Slew limits, dB per second.
const UP_DB_S: f32 = 3.0;
const FAST_UP_DB_S: f32 = 12.0;
const DOWN_DB_S: f32 = -10.0;
/// Counted blocks of the fast phase (2 s of 100 ms blocks).
const FAST_BLOCKS: u32 = 20;
/// A block counts when its mean VAD is at least this...
const VAD_GATE: f64 = 0.6;
/// ...and its loudness is at least this, LUFS.
const ABS_GATE_LUFS: f32 = -70.0;
/// Blocks in the 3 s window.
const WINDOW: usize = 30;
/// Once the gain has reached its target, it moves again only when the target is more than
/// this far away, dB: the 3 s window of real speech wanders by tenths of a dB, and following
/// every wander makes the gain hunt up and down.
const DEADBAND_DB: f32 = 0.5;
/// Gain drop of the peak guard, dB.
const PEAK_GUARD_DB: f32 = 1.0;
/// After a peak-guard drop the gain does not rise for this long (1 s), so the guard and the
/// slow rise toward a target computed from quieter blocks never take turns.
const GUARD_HOLD_SAMPLES: u32 = RATE as u32;

/// Mean square of a BS.1770 loudness (inverse of `-0.691 + 10 log10(ms)`).
fn ms_of_lufs(lufs: f32) -> f64 {
    10f64.powf((f64::from(lufs) + 0.691) / 10.0)
}

/// Automatic gain toward -18 LUFS. No allocation after [`Leveler::new`].
#[derive(Clone, Debug)]
pub struct Leveler {
    meter: KMeter,
    /// Current gain, dB.
    g_db: f32,
    /// Gain reached at the end of the last [`Leveler::apply`], dB.
    applied_db: f32,
    max_db: f32,
    /// Gain the slew is heading to, dB.
    target_db: f32,
    /// The last completed block counted, so the gain may move.
    moving: bool,
    /// Heading to the target after it left the deadband (until it is reached).
    tracking: bool,
    /// Input-referred mean square of each block in the window (0 when it did not count).
    window: [f64; WINDOW],
    counted: [bool; WINDOW],
    head: usize,
    /// Counted blocks since the last [`Leveler::clear_window`] (saturating).
    speech_blocks: u32,
    /// Samples left in which the gain may not rise (after a peak-guard drop).
    no_rise_samples: u32,
    /// Block in progress: sum of VAD and of the applied power gain, per sample.
    vad_sum: f64,
    gain_pow_sum: f64,
    block_samples: u64,
    scratch: [f32; FRAME],
}

impl Leveler {
    /// A leveler with the gain clamped to `[-10, max_db]` dB, starting at +12 dB.
    pub fn new(max_db: f32) -> Self {
        let max_db = sanitize_max(max_db);
        let g = START_DB.clamp(MIN_DB, max_db);
        Self {
            meter: KMeter::new(),
            g_db: g,
            applied_db: g,
            max_db,
            target_db: g,
            moving: false,
            tracking: false,
            window: [0.0; WINDOW],
            counted: [false; WINDOW],
            head: 0,
            speech_blocks: 0,
            no_rise_samples: 0,
            vad_sum: 0.0,
            gain_pow_sum: 0.0,
            block_samples: 0,
            scratch: [0.0; FRAME],
        }
    }

    /// Current gain, dB.
    pub fn gain_db(&self) -> f32 {
        self.g_db
    }

    /// Top of the clamp, dB. The gain can be above it for a while after
    /// [`Leveler::set_max_db`] lowered it.
    pub fn max_db(&self) -> f32 {
        self.max_db
    }

    /// Changes the top of the clamp. A gain above the new top is not clamped at once: each
    /// [`Leveler::measure`] lowers it at the -10 dB/s slew until it reaches the top (a profile
    /// switch must not click, spec §5 step 5 as amended in Task 11).
    pub fn set_max_db(&mut self, max_db: f32) {
        self.max_db = sanitize_max(max_db);
        self.target_db = self.target_db.clamp(MIN_DB, self.max_db);
    }

    /// Session marker: the 3 s window and the fast phase restart; the gain is kept.
    pub fn clear_window(&mut self) {
        self.meter.clear();
        self.window = [0.0; WINDOW];
        self.counted = [false; WINDOW];
        self.head = 0;
        self.speech_blocks = 0;
        self.no_rise_samples = 0;
        self.moving = false;
        self.tracking = false;
        self.target_db = self.g_db;
        self.vad_sum = 0.0;
        self.gain_pow_sum = 0.0;
        self.block_samples = 0;
    }

    /// Applies the gain, ramping linearly per sample from the previous frame's gain to the
    /// current one (the last sample gets exactly the current gain).
    pub fn apply(&mut self, buf: &mut [f32]) {
        let from = super::db_to_lin(self.applied_db);
        let to = super::db_to_lin(self.g_db);
        let n = buf.len();
        if from == to {
            for s in buf.iter_mut() {
                *s *= to;
            }
        } else if let Some((last, rest)) = buf.split_last_mut() {
            let step = (to - from) / n as f32;
            for (i, s) in rest.iter_mut().enumerate() {
                *s *= from + step * (i + 1) as f32;
            }
            *last *= to;
        }
        self.applied_db = self.g_db;
    }

    /// Peak guard: a post-gain peak above full scale drops the gain 1 dB for the next frame.
    pub fn peak_guard(&mut self, post_gain_peak: f32) {
        if post_gain_peak > 1.0 {
            // Never above the previous gain, so no upper clamp (that could jump down when a
            // lowered maximum is still being ramped to).
            self.g_db = (self.g_db - PEAK_GUARD_DB).max(MIN_DB);
            self.no_rise_samples = GUARD_HOLD_SAMPLES;
        }
    }

    /// Measures the post-denoiser frame `post` with its VAD probability `vad` and moves the
    /// gain one frame's worth of slew. Meant for whole frames; a block that completes inside a
    /// call is credited with that call's VAD. Non-finite samples count as silence.
    pub fn measure(&mut self, post: &[f32], vad: f32) {
        let vad = if vad.is_finite() {
            f64::from(vad.clamp(0.0, 1.0))
        } else {
            0.0
        };
        let gain_pow = f64::from(super::db_to_lin(self.applied_db)).powi(2);
        for chunk in post.chunks(FRAME) {
            let n = chunk.len();
            for (d, &s) in self.scratch.iter_mut().zip(chunk) {
                *d = if s.is_finite() { s } else { 0.0 };
            }
            self.vad_sum += vad * n as f64;
            self.gain_pow_sum += gain_pow * n as f64;
            self.block_samples += n as u64;
            if let Some(lufs) = self.meter.push(&self.scratch[..n]) {
                self.end_block(lufs);
            }
        }
        let secs = post.len() as f32 / RATE as f32;
        // The top of the clamp for this call: the maximum, or, while the gain is above a
        // lowered maximum, one call's worth of the down slew below the gain.
        let hi = if self.g_db > self.max_db {
            (self.g_db + DOWN_DB_S * secs).max(self.max_db)
        } else {
            self.max_db
        };
        let diff = self.target_db - self.g_db;
        if self.moving && (self.tracking || diff.abs() > DEADBAND_DB) {
            let up = if self.speech_blocks <= FAST_BLOCKS {
                FAST_UP_DB_S
            } else {
                UP_DB_S
            };
            let up = if self.no_rise_samples > 0 { 0.0 } else { up };
            let delta = diff.clamp(DOWN_DB_S * secs, up * secs);
            self.g_db = (self.g_db + delta).clamp(MIN_DB, hi);
            // Follow all the way to the target, then settle until it leaves the deadband.
            self.tracking = delta != diff && self.g_db != self.target_db;
        } else {
            self.g_db = self.g_db.min(hi);
        }
        self.no_rise_samples = self
            .no_rise_samples
            .saturating_sub(u32::try_from(post.len()).unwrap_or(u32::MAX));
    }

    fn end_block(&mut self, lufs: f32) {
        let samples = self.block_samples.max(1) as f64;
        let mean_vad = self.vad_sum / samples;
        let mean_gain_pow = (self.gain_pow_sum / samples).max(f64::MIN_POSITIVE);
        self.vad_sum = 0.0;
        self.gain_pow_sum = 0.0;
        self.block_samples = 0;

        let counts = mean_vad >= VAD_GATE && lufs >= ABS_GATE_LUFS;
        self.window[self.head] = if counts {
            ms_of_lufs(lufs) / mean_gain_pow
        } else {
            0.0
        };
        self.counted[self.head] = counts;
        self.head = (self.head + 1) % WINDOW;
        self.moving = counts;
        if !counts {
            return;
        }
        self.speech_blocks = self.speech_blocks.saturating_add(1);
        let (sum, n) = self
            .window
            .iter()
            .zip(self.counted)
            .filter(|(_, c)| *c)
            .fold((0.0f64, 0u32), |(s, n), (ms, _)| (s + ms, n + 1));
        // The window's loudness referred to the input; at the current gain it is
        // `input + g`, so `g + (-18 - (input + g)) = -18 - input`.
        let input_lufs = -0.691 + 10.0 * (sum / f64::from(n.max(1))).log10();
        let target = (TARGET_LUFS - input_lufs) as f32;
        if target.is_finite() {
            self.target_db = target.clamp(MIN_DB, self.max_db);
        }
    }
}

/// A non-finite maximum falls back to the lower clamp; it is never below it.
fn sanitize_max(max_db: f32) -> f32 {
    if max_db.is_finite() {
        max_db.max(MIN_DB)
    } else {
        MIN_DB
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{FRAME, db_to_lin};

    /// Deterministic white noise at RMS `rms`.
    struct Noise {
        rng: u64,
        amp: f32,
    }

    impl Noise {
        fn new(rms: f32) -> Self {
            // Uniform on [-1, 1) has RMS 1/sqrt(3).
            Self {
                rng: 0x2545_F491_4F6C_DD1D,
                amp: rms * 3f32.sqrt(),
            }
        }

        fn frame(&mut self) -> [f32; FRAME] {
            let mut f = [0.0f32; FRAME];
            for s in &mut f {
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 7;
                self.rng ^= self.rng << 17;
                let u = (self.rng >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0;
                *s = u * self.amp;
            }
            f
        }
    }

    /// Runs `frames` frames of noise at `rms` (before the gain) through apply + measure, as the
    /// chain does with the denoiser left out. Returns the gain after each frame.
    fn run(lev: &mut Leveler, noise: &mut Noise, frames: usize, vad: f32) -> Vec<f32> {
        (0..frames)
            .map(|_| {
                let mut f = noise.frame();
                lev.apply(&mut f);
                lev.measure(&f, vad);
                lev.gain_db()
            })
            .collect()
    }

    const PER_S: usize = 100;

    #[test]
    fn starts_at_12_db() {
        assert_eq!(Leveler::new(30.0).gain_db(), 12.0);
    }

    #[test]
    fn holds_without_counted_blocks() {
        for rms in [0.0, 0.001, 0.05, 0.5] {
            let mut lev = Leveler::new(30.0);
            let g = run(&mut lev, &mut Noise::new(rms), 10 * PER_S, 0.0);
            assert!(g.iter().all(|&g| g == 12.0), "rms {rms}");
        }
        // Speech-like VAD but below -70 LUFS does not count either.
        let mut lev = Leveler::new(30.0);
        let g = run(&mut lev, &mut Noise::new(1e-6), 10 * PER_S, 1.0);
        assert!(g.iter().all(|&g| g == 12.0));
    }

    #[test]
    fn rises_at_most_3_db_per_s() {
        // Quiet speech (-80 dBFS): the target is at the max (+60), so the slew limits it.
        let mut lev = Leveler::new(60.0);
        let mut noise = Noise::new(0.0001);
        let g = run(&mut lev, &mut noise, 10 * PER_S, 1.0);
        // After the 2 s fast phase (blocks 1..=20, until 2.1 s), 3 dB/s.
        let fast_end = g[21 * PER_S / 10 - 1];
        for s in 4..9 {
            let rise = g[s * PER_S - 1] - g[(s - 1) * PER_S - 1];
            assert!(rise <= 3.0 + 1e-3, "second {s}: {rise} dB");
            assert!(rise >= 2.9, "second {s}: {rise} dB");
        }
        assert!(g[9 * PER_S - 1] - fast_end <= 3.0 * 6.9 + 1e-2);
    }

    #[test]
    fn fast_phase_rises_12_db_per_s_for_2_s() {
        let mut lev = Leveler::new(60.0);
        let mut noise = Noise::new(0.0001);
        let g = run(&mut lev, &mut noise, 3 * PER_S, 1.0);
        let at_1s = g[PER_S - 1] - 12.0;
        let at_3s = g[3 * PER_S - 1] - 12.0;
        // The first block completes at 0.1 s; nothing moves before.
        assert_eq!(g[8], 12.0);
        assert!((12.0 * 0.9 - 0.2..=12.0).contains(&at_1s), "1 s: {at_1s}");
        // 2 s at 12 dB/s then 3 dB/s: at most 24 + 3.
        assert!((24.0 - 1.5..=27.0).contains(&at_3s), "3 s: {at_3s}");
    }

    #[test]
    fn falls_at_most_10_db_per_s() {
        // Loud speech (-12 dBFS before a +12 dB gain): the target is far below.
        let mut lev = Leveler::new(30.0);
        let mut noise = Noise::new(0.25);
        let g = run(&mut lev, &mut noise, 2 * PER_S, 1.0);
        let fall_1s = 12.0 - g[PER_S - 1];
        assert!((8.9..=10.0).contains(&fall_1s), "1 s: {fall_1s}");
        for w in g.windows(2) {
            assert!(w[0] - w[1] <= 0.1 + 1e-4, "per frame: {} -> {}", w[0], w[1]);
        }
    }

    #[test]
    fn levels_to_minus_18_lufs() {
        // -40 dBFS white noise: K-weighting adds a little, so check the meter's view.
        let mut lev = Leveler::new(30.0);
        let mut noise = Noise::new(0.01);
        run(&mut lev, &mut noise, 20 * PER_S, 1.0);
        let mut meter = KMeter::new();
        for _ in 0..30 {
            let mut f = noise.frame();
            lev.apply(&mut f);
            lev.measure(&f, 1.0);
            meter.push(&f);
        }
        let l = meter.short_term_lufs();
        assert!((l + 18.0).abs() <= 0.5, "{l} LUFS");
    }

    #[test]
    fn clamped_to_minus_10_and_max() {
        let mut lev = Leveler::new(24.0);
        run(&mut lev, &mut Noise::new(0.0005), 30 * PER_S, 1.0);
        assert_eq!(lev.gain_db(), 24.0);
        let mut lev = Leveler::new(30.0);
        run(&mut lev, &mut Noise::new(0.9), 10 * PER_S, 1.0);
        assert_eq!(lev.gain_db(), -10.0);
        // A lower max is reached by a ramp (lowering_the_max_ramps_down), then held.
        let mut lev = Leveler::new(30.0);
        lev.set_max_db(5.0);
        run(&mut lev, &mut Noise::new(0.0005), 2 * PER_S, 1.0);
        assert_eq!(lev.gain_db(), 5.0);
        lev.set_max_db(f32::NAN);
        run(&mut lev, &mut Noise::new(0.0005), 2 * PER_S, 1.0);
        assert_eq!(lev.gain_db(), -10.0);
    }

    /// Spec §5 step 5, amended in Task 11: when a profile change lowers the maximum below the
    /// gain (Far +36 -> Ear +24 dB), the gain falls at the -10 dB/s slew, in speech and in
    /// pauses alike, instead of jumping; then it stays at the new maximum.
    #[test]
    fn lowering_the_max_ramps_down() {
        for vad in [1.0, 0.0] {
            let mut lev = Leveler::new(36.0);
            // Quiet speech: the target is above +36, so the gain ends at the max.
            run(&mut lev, &mut Noise::new(0.0005), 20 * PER_S, 1.0);
            assert_eq!(lev.gain_db(), 36.0);
            lev.set_max_db(24.0);
            assert_eq!(lev.gain_db(), 36.0, "not clamped at once");
            let g = run(&mut lev, &mut Noise::new(0.0005), 2 * PER_S, vad);
            let mut prev = 36.0f32;
            for &x in &g {
                assert!(
                    prev - x <= 0.1 + 1e-4,
                    "vad {vad}: {prev} -> {x} in one frame"
                );
                assert!(x <= prev, "vad {vad}: never up while above the max");
                prev = x;
            }
            // 12 dB at 10 dB/s: 1.2 s.
            assert!(g[118] > 24.0, "vad {vad}: {}", g[118]);
            assert_eq!(g[120], 24.0, "vad {vad}");
            assert!(g[120..].iter().all(|&x| x == 24.0), "vad {vad}");
            // The applied gain ramps within each frame too: no sample-to-sample jump.
            let mut lev = Leveler::new(36.0);
            run(&mut lev, &mut Noise::new(0.0005), 20 * PER_S, 1.0);
            lev.set_max_db(24.0);
            let mut prev = db_to_lin(36.0);
            for _ in 0..150 {
                let mut f = [1.0f32; FRAME];
                lev.apply(&mut f);
                lev.measure(&f, vad);
                for &s in &f {
                    assert!((prev - s).abs() <= prev * 1e-3, "vad {vad}: {prev} -> {s}");
                    prev = s;
                }
            }
        }
        // A peak-guard drop while above the max still drops 1 dB (it never adds).
        let mut lev = Leveler::new(36.0);
        run(&mut lev, &mut Noise::new(0.0005), 20 * PER_S, 1.0);
        lev.set_max_db(24.0);
        lev.peak_guard(2.0);
        assert_eq!(lev.gain_db(), 35.0);
    }

    #[test]
    fn peak_guard_drops_1_db_next_frame() {
        let mut lev = Leveler::new(30.0);
        lev.peak_guard(1.0);
        assert_eq!(lev.gain_db(), 12.0);
        lev.peak_guard(1.5);
        assert_eq!(lev.gain_db(), 11.0);
        // The next frame ramps from +12 to +11 dB.
        let mut f = [1.0f32; FRAME];
        lev.apply(&mut f);
        assert!((f[0] - db_to_lin(12.0)).abs() < 0.01);
        assert_eq!(f[FRAME - 1], db_to_lin(11.0));
        // No hold: the next frame stays at +11 (nothing else moved it).
        let mut f = [1.0f32; FRAME];
        lev.apply(&mut f);
        assert!(f.iter().all(|&s| s == db_to_lin(11.0)));
        let mut lev = Leveler::new(30.0);
        lev.peak_guard(f32::NAN);
        assert_eq!(lev.gain_db(), 12.0);
    }

    #[test]
    fn clear_window_keeps_gain_and_restarts_fast_phase() {
        let mut lev = Leveler::new(60.0);
        let mut noise = Noise::new(0.0001);
        run(&mut lev, &mut noise, 5 * PER_S, 1.0);
        let g = lev.gain_db();
        lev.clear_window();
        assert_eq!(lev.gain_db(), g);
        // Back in the fast phase: the next second rises about 12 dB, not 3.
        let after = run(&mut lev, &mut noise, PER_S, 1.0);
        let rise = after[PER_S - 1] - g;
        assert!(rise > 9.0 && rise <= 12.0, "{rise}");
        // And a cleared window holds until a block counts again.
        lev.clear_window();
        let g = lev.gain_db();
        let held = run(&mut lev, &mut noise, 2 * PER_S, 0.0);
        assert!(held.iter().all(|&x| x == g));
    }

    #[test]
    fn holds_in_pauses_after_speech() {
        let mut lev = Leveler::new(30.0);
        let mut noise = Noise::new(0.001);
        run(&mut lev, &mut noise, 2 * PER_S, 1.0);
        let g = lev.gain_db();
        let pause = run(&mut lev, &mut noise, 10 * PER_S, 0.1);
        // At most the rest of the block in progress moves it.
        assert!(
            pause.iter().all(|&x| x - g <= 0.13),
            "{g} -> {:?}",
            pause.last()
        );
    }

    /// Deadband: once settled, the gain ignores target changes within +-DEADBAND_DB (the 3 s
    /// window of real speech wanders by tenths of a dB), so it does not hunt up and down; a
    /// larger change is followed all the way.
    #[test]
    fn settled_gain_ignores_small_target_changes() {
        let mut lev = Leveler::new(30.0);
        let mut noise = Noise::new(0.01);
        run(&mut lev, &mut noise, 20 * PER_S, 1.0);
        let settled = lev.gain_db();
        // 0.4 dB louder: inside the deadband.
        let mut louder = Noise::new(0.01 * db_to_lin(0.4));
        let g = run(&mut lev, &mut louder, 10 * PER_S, 1.0);
        assert!(
            g.iter().all(|&x| x == settled),
            "{settled} -> {:?}",
            g.last()
        );
        // 3 dB louder: followed to the new target.
        let mut much = Noise::new(0.01 * db_to_lin(3.0));
        run(&mut lev, &mut much, 10 * PER_S, 1.0);
        let moved = settled - lev.gain_db();
        // Within the deadband of the exact 3 dB (the window itself wanders a little).
        assert!((moved - 3.0).abs() <= DEADBAND_DB, "moved {moved} dB");
    }

    /// The peak guard and the slow rise must not take turns (down 1 dB, up a little, down...):
    /// after a guard drop the gain does not rise for 1 s.
    #[test]
    fn no_rise_for_1_s_after_a_guard_drop() {
        let mut lev = Leveler::new(60.0);
        let mut noise = Noise::new(0.0001);
        run(&mut lev, &mut noise, 3 * PER_S, 1.0);
        lev.peak_guard(2.0);
        let dropped = lev.gain_db();
        let g = run(&mut lev, &mut noise, 2 * PER_S, 1.0);
        assert!(
            g[..PER_S].iter().all(|&x| x == dropped),
            "{dropped}: {:?}",
            &g[..10]
        );
        assert!(
            g[2 * PER_S - 1] > dropped + 1.0,
            "rises again: {:?}",
            g.last()
        );
    }

    #[test]
    fn non_finite_input_stays_finite() {
        let mut lev = Leveler::new(30.0);
        for _ in 0..50 {
            lev.measure(&[f32::NAN; FRAME], f32::NAN);
            lev.measure(&[f32::INFINITY; FRAME], 1.0);
        }
        assert!(lev.gain_db().is_finite());
        let mut f = [0.1f32; FRAME];
        lev.apply(&mut f);
        assert!(f.iter().all(|s| s.is_finite()));
    }
}
