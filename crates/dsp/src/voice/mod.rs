//! The PC voice chain (phase 3): building blocks that clean and level the phone's microphone.
//!
//! Samples are `f32` on [-1, 1] at [`RATE`], processed in frames of [`FRAME`] samples.
//! Real-time contract for everything here: no allocation after construction, no locks, no
//! logging, no I/O; per-sample work is bounded.

pub mod biquad;
pub mod compressor;
pub mod deesser;
pub mod leveler;
pub mod limiter;
pub mod meter;

pub use biquad::{Biquad, Coeffs, Hpf4, k_weighting};
pub use compressor::Compressor;
pub use deesser::DeEsser;
pub use leveler::Leveler;
pub use limiter::Limiter;
pub use meter::{InputLevel, KMeter, input_level};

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
