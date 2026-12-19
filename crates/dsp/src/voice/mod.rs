//! The PC voice chain (phase 3): building blocks that clean and level the phone's microphone,
//! the profiles, and [`VoiceChain`], which runs them in order (§5).
//!
//! Samples are `f32` on [-1, 1] at [`RATE`], processed in frames of [`FRAME`] samples.
//! Real-time contract for everything here: no allocation after construction, no locks, no
//! logging, no I/O; per-sample work is bounded.

pub mod auto;
pub mod biquad;
pub mod chain;
pub mod compressor;
pub mod deesser;
pub mod denoise;
mod floor;
pub mod leveler;
pub mod limiter;
pub mod meter;
pub mod profiles;

pub use auto::{AutoProfile, AutoReason, Posture, QUIET_SPEECH_DBFS, SensorState};
pub use biquad::{Biquad, Coeffs, Hpf4, k_weighting};
pub use chain::{
    ChainReport, StageBypass, VoiceChain, VoiceCommand, VoiceConfig, from_i16, to_i16,
};
pub use compressor::Compressor;
pub use deesser::DeEsser;
pub use denoise::{DENOISE_DELAY, DelayLine, DenoiseMix, DenoiseMode, Denoiser, RnnDenoiser};
pub use leveler::Leveler;
pub use limiter::Limiter;
pub use meter::{InputLevel, KMeter, input_level};
pub use profiles::{
    AIR_HZ, EAR, FAR, FLAT, HAND, LOW_SHELF_HZ, MUD_Q, PRESENCE_Q, ProfileId, TABLE, VoiceProfile,
    profile,
};

/// Samples per frame (10 ms at 48 kHz), the unit the chain processes.
pub const FRAME: usize = 480;
/// Sample rate of the chain, in Hz.
pub const RATE: f64 = 48_000.0;

/// Floor of [`lin_to_db`], in dB.
const DB_FLOOR: f32 = -120.0;

/// Decibels to a linear amplitude factor.
pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A linear amplitude to decibels, floored at -120 dB for `x <= 1e-6` (and for NaN), so the
/// result is never NaN or minus infinity.
pub fn lin_to_db(x: f32) -> f32 {
    if x > 1e-6 {
        (20.0 * x.log10()).max(DB_FLOOR)
    } else {
        DB_FLOOR
    }
}

/// One-pole smoothing coefficient for a time constant of `tau` seconds at [`RATE`]:
/// `1 - exp(-1 / (tau fs))`.
pub(crate) fn one_pole(tau: f64) -> f64 {
    1.0 - (-1.0 / (tau * RATE)).exp()
}

/// Envelope values below this (about -200 dB in power) are flushed to zero, so a decaying
/// envelope never turns subnormal (slow on x86) in long silence.
const ENV_TINY: f64 = 1e-20;

/// Branching one-pole: `attack` while `x` is above `env`, `release` otherwise. A result below
/// [`ENV_TINY`] in magnitude is flushed to exactly 0.
#[inline]
pub(crate) fn follow(env: f64, x: f64, attack: f64, release: f64) -> f64 {
    let k = if x > env { attack } else { release };
    let y = env + k * (x - env);
    if y.abs() < ENV_TINY { 0.0 } else { y }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lin_to_db_floor_is_finite() {
        assert_eq!(lin_to_db(0.0), -120.0);
        assert_eq!(lin_to_db(1e-9), -120.0);
        assert!((lin_to_db(1.0)).abs() < 1e-6);
        assert!((db_to_lin(-6.0) - 0.501_187).abs() < 1e-5);
    }
}
